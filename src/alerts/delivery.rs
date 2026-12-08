use std::{fmt, time::Duration};

use reqwest::{Client, StatusCode, Url, redirect::Policy};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{AlertStore, Notification};

#[derive(Clone)]
pub struct WebhookClient(Client);

#[derive(Debug)]
pub struct DeliveryError {
    retryable: bool,
    detail: String,
}

impl DeliveryError {
    fn new(retryable: bool, detail: impl Into<String>) -> Self {
        Self {
            retryable,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for DeliveryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.detail.fmt(f)
    }
}

impl std::error::Error for DeliveryError {}

pub fn webhook_url(input: &str) -> Result<Url, &'static str> {
    let invalid = "请输入有效的企业微信群机器人 Webhook 地址";
    let url = Url::parse(input.trim()).map_err(|_| invalid)?;
    if url.scheme() != "https"
        || url.host_str() != Some("qyapi.weixin.qq.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.path() != "/cgi-bin/webhook/send"
    {
        return Err(invalid);
    }
    let Some(("key", key)) = url.query().and_then(|query| query.split_once('=')) else {
        return Err(invalid);
    };
    if key.is_empty()
        || key.len() > 128
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(invalid);
    }
    Ok(url)
}

impl WebhookClient {
    pub fn new() -> reqwest::Result<Self> {
        Client::builder()
            .https_only(true)
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(5))
            .build()
            .map(Self)
    }

    pub async fn send(&self, address: &str, text: &str) -> Result<(), DeliveryError> {
        let url = webhook_url(address).map_err(|message| DeliveryError::new(false, message))?;
        let response = self
            .0
            .post(url)
            .json(&json!({ "msgtype": "text", "text": { "content": text } }))
            .send()
            .await
            .map_err(|error| {
                let retryable = error.is_timeout() || error.is_connect() || error.is_request();
                DeliveryError::new(retryable, "无法连接企业微信或请求超时")
            })?;
        let status = response.status();
        if !status.is_success() {
            let retryable = status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS;
            return Err(DeliveryError::new(
                retryable,
                format!("企业微信返回 HTTP {}", status.as_u16()),
            ));
        }
        #[derive(Deserialize)]
        struct Receipt {
            errcode: i64,
        }
        let receipt: Receipt = response.json().await.map_err(|error| {
            DeliveryError::new(
                error.is_timeout() || error.is_body(),
                "企业微信返回无效响应",
            )
        })?;
        match receipt.errcode {
            0 => Ok(()),
            code => Err(DeliveryError::new(
                matches!(code, -1 | 45009),
                format!("企业微信拒绝发送（错误码 {code}），请检查机器人和 Webhook 地址"),
            )),
        }
    }
}

pub(super) async fn run(
    store: AlertStore,
    client: WebhookClient,
    mut messages: mpsc::Receiver<Notification>,
    cancel: CancellationToken,
) {
    let delays = [Duration::from_secs(1), Duration::from_secs(3)];
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            next = messages.recv() => {
                let Some(message) = next else { break };
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = deliver(&store, message, &delays, |address, content| {
                        let client = client.clone();
                        async move { client.send(&address, &content).await }
                    }) => {}
                }
            }
        }
    }
}

async fn deliver<F>(
    store: &AlertStore,
    message: Notification,
    delays: &[Duration],
    mut send: impl FnMut(String, String) -> F,
) where
    F: Future<Output = Result<(), DeliveryError>> + Send,
{
    for attempt in 0..=delays.len() {
        let webhook = store
            .active_webhook(
                message.rule_id,
                message.rule_revision,
                message.channel_id,
                message.channel_revision,
            )
            .await;
        let webhook = match webhook {
            Ok(Some(webhook)) => webhook,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, rule_id = message.rule_id, "读取企业微信渠道失败");
                return;
            }
        };
        match send(webhook, message.content.clone()).await {
            Ok(()) => return,
            Err(error) => {
                if error.retryable
                    && let Some(delay) = delays.get(attempt)
                {
                    tokio::time::sleep(*delay).await;
                    continue;
                }
                tracing::warn!(
                    %error,
                    rule_id = message.rule_id,
                    channel_id = message.channel_id,
                    attempts = attempt + 1,
                    "企业微信通知发送失败"
                );
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        alerts::{RuleInput, RuleKind},
        db::Database,
    };

    const ADDRESS: &str = "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=test-robot";

    #[test]
    fn only_enterprise_wechat_robot_urls_are_accepted() {
        assert!(webhook_url(ADDRESS).is_ok());
        assert!(webhook_url("http://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=test").is_err());
        assert!(webhook_url("https://example.com/cgi-bin/webhook/send?key=test").is_err());
        assert!(
            webhook_url("https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=test&extra=x")
                .is_err()
        );
    }

    #[tokio::test]
    async fn delivery_is_bounded_and_rechecks_disabled_channels() {
        let db = Database::connect_memory().await.unwrap();
        let store = db.alert_store();
        let channel_id = store.create_channel("值班群", ADDRESS, true).await.unwrap();
        let rule_id = store
            .create_rule(&RuleInput {
                name: "OOM".into(),
                kind: RuleKind::Oom,
                container_id: None,
                threshold: None,
                duration_seconds: None,
                channel_id,
                enabled: true,
            })
            .await
            .unwrap();
        let message = || Notification {
            rule_id,
            rule_revision: 1,
            channel_id,
            channel_revision: 1,
            content: "OOM".into(),
        };
        let mut target_attempts = 0;
        deliver(
            &store,
            message(),
            &[Duration::ZERO; 2],
            |address, content| {
                assert_eq!(address, ADDRESS);
                assert_eq!(content, "OOM");
                target_attempts += 1;
                async { Err(DeliveryError::new(true, "短时故障")) }
            },
        )
        .await;
        assert_eq!(target_attempts, 3);

        let mut permanent_attempts = 0;
        deliver(&store, message(), &[Duration::ZERO; 2], |_, _| {
            permanent_attempts += 1;
            async { Err(DeliveryError::new(false, "永久失败")) }
        })
        .await;
        assert_eq!(permanent_attempts, 1);

        let mut enabled_attempts = 0;
        deliver(&store, message(), &[Duration::ZERO; 2], |_, _| {
            enabled_attempts += 1;
            let store = store.clone();
            async move {
                store
                    .update_channel(channel_id, "值班群", None, false)
                    .await
                    .unwrap();
                Err(DeliveryError::new(true, "短时故障"))
            }
        })
        .await;
        assert_eq!(enabled_attempts, 1);
    }
}
