use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqlitePool};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
pub enum RuleKind {
    HostCpu,
    HostMemory,
    ContainerCpu,
    ContainerMemory,
    Oom,
    NonZeroExit,
}

impl RuleKind {
    pub fn is_host(self) -> bool {
        matches!(self, Self::HostCpu | Self::HostMemory)
    }

    pub fn is_event(self) -> bool {
        matches!(self, Self::Oom | Self::NonZeroExit)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::HostCpu | Self::ContainerCpu => "CPU",
            Self::HostMemory | Self::ContainerMemory => "内存",
            Self::Oom => "容器 OOM",
            Self::NonZeroExit => "容器非零退出",
        }
    }
}

#[derive(Deserialize)]
pub struct RuleInput {
    pub name: String,
    pub kind: RuleKind,
    pub container_id: Option<String>,
    pub threshold: Option<f64>,
    pub duration_seconds: Option<i64>,
    pub channel_id: i64,
    pub enabled: bool,
}

impl RuleInput {
    pub fn validate(&mut self) -> Result<(), &'static str> {
        self.name = name(&self.name)?.to_owned();
        if let Some(id) = self.container_id.as_deref()
            && (self.kind.is_host()
                || id.is_empty()
                || id.len() > 64
                || !id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            return Err("请选择有效的容器目标");
        }
        if self.channel_id <= 0 {
            return Err("请选择一个通知渠道");
        }
        if self.kind.is_event() {
            if self.threshold.is_some() || self.duration_seconds.is_some() {
                return Err("容器事件规则无需填写阈值和持续时间");
            }
        } else if !self.threshold.is_some_and(|threshold| {
            threshold.is_finite()
                && threshold >= 0.0
                && (self.kind == RuleKind::ContainerCpu || threshold <= 100.0)
        }) || !self
            .duration_seconds
            .is_some_and(|seconds| (1..=2_592_000).contains(&seconds))
        {
            return Err("请填写有效的百分比阈值和持续时间（1 秒至 30 天）");
        }
        Ok(())
    }
}

pub fn name(value: &str) -> Result<&str, &'static str> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 80 || value.chars().any(char::is_control) {
        return Err("名称应包含 1 至 80 个字符");
    }
    Ok(value)
}

#[derive(Clone, FromRow, Serialize)]
pub struct AlertRule {
    pub id: i64,
    pub name: String,
    pub kind: RuleKind,
    pub container_id: Option<String>,
    pub threshold: Option<f64>,
    pub duration_seconds: Option<i64>,
    pub channel_id: i64,
    pub enabled: bool,
    #[serde(skip)]
    pub revision: i64,
    pub channel_enabled: bool,
    #[serde(skip)]
    pub channel_revision: i64,
}

#[derive(FromRow, Serialize)]
pub struct ChannelSummary {
    pub id: i64,
    pub name: String,
    pub enabled: bool,
}

#[derive(Clone)]
pub struct AlertStore(pub(crate) SqlitePool);

impl AlertStore {
    pub async fn channels(&self) -> sqlx::Result<Vec<ChannelSummary>> {
        sqlx::query_as("SELECT id, name, enabled FROM alert_channels ORDER BY id")
            .fetch_all(&self.0)
            .await
    }

    pub async fn rules(&self) -> sqlx::Result<Vec<AlertRule>> {
        self.read_rules(false).await
    }

    pub(crate) async fn enabled_rules(&self) -> sqlx::Result<Vec<AlertRule>> {
        self.read_rules(true).await
    }

    async fn read_rules(&self, enabled_only: bool) -> sqlx::Result<Vec<AlertRule>> {
        sqlx::query_as(
            "SELECT r.id, r.name, r.kind, r.container_id, r.threshold, r.duration_seconds,
                    r.channel_id, r.enabled, r.revision, c.enabled AS channel_enabled,
                    c.revision AS channel_revision
             FROM alert_rules r JOIN alert_channels c ON c.id = r.channel_id
             WHERE NOT ? OR r.enabled ORDER BY r.id",
        )
        .bind(enabled_only)
        .fetch_all(&self.0)
        .await
    }

    pub async fn create_channel(
        &self,
        name: &str,
        webhook: &str,
        enabled: bool,
    ) -> sqlx::Result<i64> {
        let result =
            sqlx::query("INSERT INTO alert_channels(name, webhook, enabled) VALUES (?, ?, ?)")
                .bind(name)
                .bind(webhook)
                .bind(enabled)
                .execute(&self.0)
                .await?;
        Ok(result.last_insert_rowid())
    }

    pub async fn update_channel(
        &self,
        id: i64,
        name: &str,
        webhook: Option<&str>,
        enabled: bool,
    ) -> sqlx::Result<bool> {
        let result = sqlx::query(
            "UPDATE alert_channels SET
                 revision = revision + (enabled IS NOT ?1 OR webhook IS NOT COALESCE(?2, webhook)),
                 enabled = ?1, webhook = COALESCE(?2, webhook), name = ?3
             WHERE id = ?4",
        )
        .bind(enabled)
        .bind(webhook)
        .bind(name)
        .bind(id)
        .execute(&self.0)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub(crate) async fn saved_webhook(&self, id: i64) -> sqlx::Result<Option<String>> {
        sqlx::query_scalar("SELECT webhook FROM alert_channels WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.0)
            .await
    }

    pub async fn create_rule(&self, input: &RuleInput) -> sqlx::Result<i64> {
        let result = sqlx::query(
            "INSERT INTO alert_rules(name, kind, container_id, threshold, duration_seconds, channel_id, enabled)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&input.name)
        .bind(input.kind)
        .bind(&input.container_id)
        .bind(input.threshold)
        .bind(input.duration_seconds)
        .bind(input.channel_id)
        .bind(input.enabled)
        .execute(&self.0)
        .await?;
        Ok(result.last_insert_rowid())
    }

    pub async fn update_rule(&self, id: i64, input: &RuleInput) -> sqlx::Result<bool> {
        let mut tx = self.0.begin().await?;
        let revision: Option<i64> = sqlx::query_scalar(
            "UPDATE alert_rules SET
                revision = revision + (kind IS NOT ?1 OR container_id IS NOT ?2
                    OR threshold IS NOT ?3 OR duration_seconds IS NOT ?4 OR enabled IS NOT ?5),
                kind = ?1, container_id = ?2, threshold = ?3, duration_seconds = ?4, enabled = ?5,
                name = ?6, channel_id = ?7
             WHERE id = ?8 RETURNING revision",
        )
        .bind(input.kind)
        .bind(&input.container_id)
        .bind(input.threshold)
        .bind(input.duration_seconds)
        .bind(input.enabled)
        .bind(&input.name)
        .bind(input.channel_id)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(revision) = revision {
            sqlx::query("DELETE FROM alert_metric_states WHERE rule_id = ? AND rule_revision != ?")
                .bind(id)
                .bind(revision)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(revision.is_some())
    }

    pub(crate) async fn active_webhook(
        &self,
        rule_id: i64,
        rule_revision: i64,
        channel_id: i64,
        channel_revision: i64,
    ) -> sqlx::Result<Option<String>> {
        sqlx::query_scalar(
            "SELECT c.webhook FROM alert_rules r JOIN alert_channels c ON c.id = r.channel_id
             WHERE r.id = ? AND r.revision = ? AND c.id = ? AND c.revision = ?
                AND r.enabled AND c.enabled",
        )
        .bind(rule_id)
        .bind(rule_revision)
        .bind(channel_id)
        .bind(channel_revision)
        .fetch_optional(&self.0)
        .await
    }
}
