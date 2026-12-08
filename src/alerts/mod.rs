mod delivery;
mod evaluate;
mod store;

use std::time::{Duration, Instant};

use tokio::{sync::mpsc, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use crate::{
    db::Database,
    models::{NewContainerEvent, Observation, SystemMetricSample},
};

pub use delivery::{WebhookClient, webhook_url};
pub use store::{AlertRule, AlertStore, ChannelSummary, RuleInput, RuleKind, name};

#[derive(Clone)]
pub(crate) struct AlertInput(mpsc::Sender<Input>);

#[derive(Clone, Copy)]
pub(crate) struct Tick {
    pub number: u64,
    pub at: Instant,
}

enum Input {
    System(Tick, SystemMetricSample),
    Containers(Tick, Vec<Observation>),
    Event(NewContainerEvent),
}

struct Notification {
    rule_id: i64,
    rule_revision: i64,
    channel_id: i64,
    channel_revision: i64,
    content: String,
}

impl AlertInput {
    fn enqueue(&self, input: Input) {
        if self.0.try_send(input).is_err() {
            tracing::warn!("告警评估队列暂不可用");
        }
    }

    pub(crate) fn system(&self, tick: Tick, sample: SystemMetricSample) {
        self.enqueue(Input::System(tick, sample));
    }

    pub(crate) fn containers(&self, tick: Tick, observations: Vec<Observation>) {
        self.enqueue(Input::Containers(tick, observations));
    }

    pub(crate) fn event(&self, event: &NewContainerEvent) {
        if event.action == "oom"
            || (event.action == "die" && event.exit_code.is_some_and(|code| code != 0))
        {
            self.enqueue(Input::Event(event.clone()));
        }
    }
}

pub fn start(
    db: &mut Database,
    interval: Duration,
    client: WebhookClient,
    cancel: CancellationToken,
) -> [JoinHandle<()>; 2] {
    let store = db.alert_store();
    let (input_tx, input_rx) = mpsc::channel(256);
    let (delivery_tx, delivery_rx) = mpsc::channel(256);
    db.attach_alerts(AlertInput(input_tx));
    [
        tokio::spawn(evaluate::run(
            store.clone(),
            interval,
            input_rx,
            delivery_tx,
            cancel.clone(),
        )),
        tokio::spawn(delivery::run(store, client, delivery_rx, cancel)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ContainerMetadata;

    #[tokio::test]
    async fn replayed_container_event_is_enqueued_only_after_its_first_insert() {
        let mut db = Database::connect_memory().await.unwrap();
        let (sender, mut receiver) = mpsc::channel(8);
        db.attach_alerts(AlertInput(sender));
        let mut event = NewContainerEvent {
            container: ContainerMetadata {
                docker_id: "abcd".into(),
                name: "app".into(),
                image: "example".into(),
                labels: Default::default(),
                state: "running".into(),
                status: "oom".into(),
                docker_created_at_ms: None,
                seen_at_ms: 1_000,
            },
            event_type: "container".into(),
            action: "oom".into(),
            occurred_at_ms: 1_000,
            exit_code: None,
            oom_killed: true,
            attributes: Default::default(),
        };
        db.write_event(&event).await.unwrap();
        db.write_event(&event).await.unwrap();
        assert!(matches!(receiver.try_recv(), Ok(Input::Event(_))));
        assert!(receiver.try_recv().is_err());

        event.action = "die".into();
        event.exit_code = Some(0);
        db.write_event(&event).await.unwrap();
        assert!(receiver.try_recv().is_err());
        event.occurred_at_ms += 1;
        event.exit_code = Some(1);
        db.write_event(&event).await.unwrap();
        assert!(matches!(receiver.try_recv(), Ok(Input::Event(_))));
    }
}
