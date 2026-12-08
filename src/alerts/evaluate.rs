use std::{collections::HashMap, time::Duration};

use anyhow::Result;
use sqlx::FromRow;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{AlertRule, AlertStore, Input, Notification, RuleKind, Tick};
use crate::models::NewContainerEvent;

#[derive(Clone, Copy, Default)]
struct MetricState {
    elapsed: Duration,
    last_over: Option<Tick>,
    firing: bool,
}

impl MetricState {
    fn sample(
        &mut self,
        value: f64,
        threshold: f64,
        required: Duration,
        tick: Tick,
        interval: Duration,
    ) -> Option<&'static str> {
        if value <= threshold {
            let was_firing = self.firing;
            *self = Self::default();
            return was_firing.then_some("已恢复");
        }

        if !self.firing
            && let Some(previous) = self.last_over
            && previous.number.checked_add(1) == Some(tick.number)
            && let Some(elapsed) = tick.at.checked_duration_since(previous.at)
            && elapsed <= interval.saturating_add(interval / 2)
        {
            self.elapsed = self.elapsed.saturating_add(elapsed.min(interval));
        }
        self.last_over = Some(tick);

        if !self.firing && self.elapsed >= required {
            self.firing = true;
            return Some("已触发");
        }
        None
    }
}

#[derive(FromRow)]
struct Checkpoint {
    rule_id: i64,
    target_id: String,
    rule_revision: i64,
    elapsed_ms: i64,
    firing: bool,
}

struct Evaluator {
    store: AlertStore,
    interval: Duration,
    states: HashMap<(i64, String), (i64, MetricState)>,
    delivery: mpsc::Sender<Notification>,
}

pub(super) async fn run(
    store: AlertStore,
    interval: Duration,
    mut input: mpsc::Receiver<Input>,
    delivery: mpsc::Sender<Notification>,
    cancel: CancellationToken,
) {
    let mut evaluator = Evaluator {
        store,
        interval,
        states: HashMap::new(),
        delivery,
    };
    // 恢复持续超限状态，但不把服务停机时间算作已确认的超限时间。
    if let Err(error) = evaluator.restore().await {
        tracing::error!(%error, "载入告警状态失败");
        return;
    }
    loop {
        let message = tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            message = input.recv() => message,
        };
        let Some(message) = message else { break };
        if let Err(error) = evaluator.process(message).await {
            tracing::error!(%error, "评估告警失败");
        }
    }
}

impl Evaluator {
    async fn restore(&mut self) -> Result<()> {
        let checkpoints: Vec<Checkpoint> = sqlx::query_as(
            "SELECT s.rule_id, s.target_id, s.rule_revision, s.elapsed_ms, s.firing
             FROM alert_metric_states s JOIN alert_rules r ON r.id = s.rule_id
             WHERE r.enabled AND r.revision = s.rule_revision",
        )
        .fetch_all(&self.store.0)
        .await?;
        self.states = checkpoints
            .into_iter()
            .map(|checkpoint| {
                (
                    (checkpoint.rule_id, checkpoint.target_id),
                    (
                        checkpoint.rule_revision,
                        MetricState {
                            elapsed: Duration::from_millis(checkpoint.elapsed_ms as u64),
                            firing: checkpoint.firing,
                            last_over: None,
                        },
                    ),
                )
            })
            .collect();
        Ok(())
    }

    async fn process(&mut self, input: Input) -> Result<()> {
        let rules = self.store.enabled_rules().await?;
        self.states.retain(|(id, _), (revision, _)| {
            rules
                .iter()
                .any(|rule| rule.id == *id && rule.revision == *revision)
        });

        match input {
            Input::System(tick, sample) => {
                for rule in rules.iter().filter(|rule| rule.kind.is_host()) {
                    let value = match rule.kind {
                        RuleKind::HostCpu => sample.cpu_percent,
                        _ => sample.memory_percent,
                    };
                    if let Some(value) = value {
                        self.metric(rule, "", "主机", value, tick).await?;
                    }
                }
            }
            Input::Containers(tick, observations) => {
                for observation in observations {
                    let Some(sample) = observation.sample else {
                        continue;
                    };
                    let target = &observation.container;
                    for rule in rules.iter().filter(|rule| match rule.kind {
                        RuleKind::ContainerCpu | RuleKind::ContainerMemory => {
                            matches_target(rule, &target.docker_id)
                        }
                        _ => false,
                    }) {
                        let value = match rule.kind {
                            RuleKind::ContainerCpu => sample.cpu_percent,
                            _ => sample.memory_percent,
                        };
                        if let Some(value) = value {
                            self.metric(rule, &target.docker_id, &target.name, value, tick)
                                .await?;
                        }
                    }
                }
            }
            Input::Event(event) => {
                for rule in rules.iter().filter(|rule| {
                    matches_target(rule, &event.container.docker_id)
                        && matches_event(rule.kind, &event)
                }) {
                    let description = match (rule.kind, event.exit_code) {
                        (RuleKind::NonZeroExit, Some(code)) => format!("退出码 {code}"),
                        _ => "容器因内存不足被终止".to_owned(),
                    };
                    self.notify(
                        rule,
                        format!(
                            "【Pulse 告警】{}\n对象：{}\n事件：{} · {}",
                            rule.name,
                            event.container.name,
                            rule.kind.label(),
                            description
                        ),
                    );
                }
            }
        }
        Ok(())
    }

    async fn metric(
        &mut self,
        rule: &AlertRule,
        target_id: &str,
        target_name: &str,
        value: f64,
        tick: Tick,
    ) -> Result<()> {
        let (Some(threshold), Some(seconds)) = (rule.threshold, rule.duration_seconds) else {
            return Ok(());
        };
        if !value.is_finite() {
            return Ok(());
        }
        let key = (rule.id, target_id.to_owned());
        let previous = self
            .states
            .get(&key)
            .filter(|(revision, _)| *revision == rule.revision)
            .map_or_else(MetricState::default, |(_, state)| *state);
        let mut state = previous;
        let transition = state.sample(
            value,
            threshold,
            Duration::from_secs(seconds as u64),
            tick,
            self.interval,
        );

        if value > threshold {
            if previous.elapsed != state.elapsed || previous.firing != state.firing {
                let result = sqlx::query(
                    "INSERT INTO alert_metric_states
                         (rule_id, target_id, rule_revision, elapsed_ms, firing)
                     SELECT id, ?1, revision, ?2, ?3 FROM alert_rules
                     WHERE id = ?4 AND revision = ?5 AND enabled
                     ON CONFLICT(rule_id, target_id) DO UPDATE SET
                         rule_revision = excluded.rule_revision, elapsed_ms = excluded.elapsed_ms,
                         firing = excluded.firing",
                )
                .bind(target_id)
                .bind(state.elapsed.as_millis() as i64)
                .bind(state.firing)
                .bind(rule.id)
                .bind(rule.revision)
                .execute(&self.store.0)
                .await?;
                if result.rows_affected() == 0 {
                    return Ok(());
                }
            }
            self.states.insert(key, (rule.revision, state));
        } else if self.states.remove(&key).is_some()
            && let Err(error) = sqlx::query(
                "DELETE FROM alert_metric_states
                 WHERE rule_id = ? AND target_id = ? AND rule_revision = ?",
            )
            .bind(rule.id)
            .bind(target_id)
            .bind(rule.revision)
            .execute(&self.store.0)
            .await
        {
            self.states.insert(key, (rule.revision, previous));
            return Err(error.into());
        }

        if let Some(transition) = transition {
            self.notify(
                rule,
                format!(
                    "【Pulse {transition}】{}\n对象：{target_name}\n{}：{value:.2}% · 阈值 {threshold}%",
                    rule.name,
                    rule.kind.label(),
                ),
            );
        }
        Ok(())
    }

    fn notify(&self, rule: &AlertRule, content: String) {
        if rule.channel_enabled
            && self
                .delivery
                .try_send(Notification {
                    rule_id: rule.id,
                    rule_revision: rule.revision,
                    channel_id: rule.channel_id,
                    channel_revision: rule.channel_revision,
                    content,
                })
                .is_err()
        {
            tracing::warn!(rule_id = rule.id, "通知队列暂不可用");
        }
    }
}

fn matches_target(rule: &AlertRule, target_id: &str) -> bool {
    rule.container_id
        .as_deref()
        .is_none_or(|id| id == target_id)
}

fn matches_event(kind: RuleKind, event: &NewContainerEvent) -> bool {
    match kind {
        RuleKind::Oom => event.action == "oom",
        RuleKind::NonZeroExit => {
            event.action == "die" && event.exit_code.is_some_and(|code| code != 0)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn missing_ticks_pause_elapsed_and_do_not_recover_an_active_alert() {
        let interval = Duration::from_secs(60);
        let required = interval * 2;
        let start = Instant::now();
        let tick = |number| Tick {
            number,
            at: start + interval * number as u32,
        };
        let mut state = MetricState::default();

        assert_eq!(state.sample(96.0, 90.0, required, tick(1), interval), None);
        assert_eq!(state.sample(96.0, 90.0, required, tick(2), interval), None);
        assert_eq!(state.elapsed, interval);
        assert_eq!(state.sample(96.0, 90.0, required, tick(4), interval), None);
        assert_eq!(state.elapsed, interval);
        assert_eq!(
            state.sample(96.0, 90.0, required, tick(5), interval),
            Some("已触发")
        );
        assert_eq!(state.sample(94.0, 90.0, required, tick(8), interval), None);
        assert!(state.firing);
        assert_eq!(
            state.sample(90.0, 90.0, required, tick(9), interval),
            Some("已恢复")
        );
        assert_eq!(state.sample(89.0, 90.0, required, tick(10), interval), None);
        assert!(!state.firing);
    }

    #[tokio::test]
    async fn restart_retains_firing_state_without_repeating_trigger() {
        use crate::{alerts::RuleInput, db::Database};

        let db = Database::connect_memory().await.unwrap();
        let store = db.alert_store();
        let channel_id = store
            .create_channel(
                "值班群",
                "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=test",
                true,
            )
            .await
            .unwrap();
        store
            .create_rule(&RuleInput {
                name: "主机 CPU".into(),
                kind: RuleKind::HostCpu,
                channel_id,
                threshold: Some(90.0),
                duration_seconds: Some(60),
                container_id: None,
                enabled: true,
            })
            .await
            .unwrap();
        let rule = store.enabled_rules().await.unwrap().remove(0);
        let interval = Duration::from_secs(60);
        let (delivery, mut messages) = mpsc::channel(8);
        let mut evaluator = Evaluator {
            store: store.clone(),
            interval,
            states: HashMap::new(),
            delivery: delivery.clone(),
        };
        let at = Instant::now();
        evaluator
            .metric(&rule, "", "主机", 99.0, Tick { number: 1, at })
            .await
            .unwrap();
        evaluator
            .metric(
                &rule,
                "",
                "主机",
                99.0,
                Tick {
                    number: 2,
                    at: at + interval,
                },
            )
            .await
            .unwrap();
        let notification = messages.try_recv().unwrap();
        assert_eq!(notification.channel_id, channel_id);
        assert!(notification.content.contains("已触发"));

        let mut restarted = Evaluator {
            store,
            interval,
            states: HashMap::new(),
            delivery,
        };
        restarted.restore().await.unwrap();
        restarted
            .metric(&rule, "", "主机", 99.0, Tick { number: 1, at })
            .await
            .unwrap();
        assert!(messages.try_recv().is_err());
        restarted
            .metric(
                &rule,
                "",
                "主机",
                89.0,
                Tick {
                    number: 2,
                    at: at + interval,
                },
            )
            .await
            .unwrap();
        assert!(messages.try_recv().unwrap().content.contains("已恢复"));
    }
}
