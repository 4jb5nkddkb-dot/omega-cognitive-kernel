//! Asynchronous event-driven broadcast bus for waking autonomous runtime workers.

use crate::error::{OmegaError, Result};
use crate::runtime::types::TriggerEvent;
use tokio::sync::broadcast;

/// Lightweight in-process broadcast bus routing [`TriggerEvent`] messages to subscribers.
#[derive(Debug, Clone)]
pub struct EventBus {
    sender: broadcast::Sender<TriggerEvent>,
}

impl EventBus {
    /// Create a new [`EventBus`] with the given ring-buffer capacity.
    pub fn new(capacity: usize) -> Result<Self> {
        if capacity == 0 {
            return Err(OmegaError::Config(
                "EventBus capacity must be greater than 0".into(),
            ));
        }
        let (sender, _) = broadcast::channel(capacity);
        Ok(Self { sender })
    }

    /// Publish an event to all active subscribers, returning the number of active receivers.
    pub fn publish(&self, event: TriggerEvent) -> usize {
        self.sender.send(event).unwrap_or(0)
    }

    /// Subscribe to all events emitted on this bus.
    pub fn subscribe(&self) -> EventSubscription {
        EventSubscription {
            receiver: self.sender.subscribe(),
            topic_prefix: None,
            lagged_events: 0,
        }
    }

    /// Subscribe only to events whose [`TriggerEvent::topic`] starts with `topic_prefix`.
    pub fn subscribe_topic(&self, topic_prefix: impl Into<String>) -> EventSubscription {
        EventSubscription {
            receiver: self.sender.subscribe(),
            topic_prefix: Some(topic_prefix.into()),
            lagged_events: 0,
        }
    }

    /// Number of currently active subscribers.
    pub fn subscriber_count(&self) -> usize {
        self.sender.receiver_count()
    }
}

/// Async subscriber handle returned by [`EventBus::subscribe`] or [`EventBus::subscribe_topic`].
#[derive(Debug)]
pub struct EventSubscription {
    receiver: broadcast::Receiver<TriggerEvent>,
    topic_prefix: Option<String>,
    lagged_events: u64,
}

impl EventSubscription {
    /// Wait for the next matching [`TriggerEvent`], returning `None` once all senders are dropped.
    ///
    /// If the subscriber lags behind the ring buffer, the skipped count is accumulated in
    /// [`Self::lagged_events`] and reception continues with the next available event.
    pub async fn recv(&mut self) -> Option<TriggerEvent> {
        loop {
            match self.receiver.recv().await {
                Ok(event) => {
                    if let Some(prefix) = &self.topic_prefix {
                        if !event.topic.starts_with(prefix.as_str()) {
                            continue;
                        }
                    }
                    return Some(event);
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    self.lagged_events = self.lagged_events.saturating_add(skipped);
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    /// Cumulative number of events skipped due to ring-buffer lag on this subscription.
    pub fn lagged_events(&self) -> u64 {
        self.lagged_events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::types::TriggerSource;
    use serde_json::json;

    #[tokio::test]
    async fn event_bus_filters_topics_and_delivers_events() {
        let bus = EventBus::new(16).expect("valid bus capacity");
        let mut fs_sub = bus.subscribe_topic("fs.");
        let mut all_sub = bus.subscribe();
        assert_eq!(bus.subscriber_count(), 2);

        let hb = TriggerEvent::new("heartbeat.tick", TriggerSource::Heartbeat, json!({"n": 1}));
        let fs = TriggerEvent::new(
            "fs.inbox.new",
            TriggerSource::FileSystem {
                path: "inbox/a.md".into(),
            },
            json!({"size": 12}),
        );

        assert_eq!(bus.publish(hb.clone()), 2);
        assert_eq!(bus.publish(fs.clone()), 2);

        let got_fs = fs_sub
            .recv()
            .await
            .expect("fs subscriber receives fs event");
        assert_eq!(got_fs.event_id, fs.event_id);

        let got_first = all_sub.recv().await.expect("all subscriber receives first");
        let got_second = all_sub
            .recv()
            .await
            .expect("all subscriber receives second");
        assert_eq!(got_first.event_id, hb.event_id);
        assert_eq!(got_second.event_id, fs.event_id);
    }

    #[tokio::test]
    async fn event_bus_tracks_lagged_events_without_panicking() {
        let bus = EventBus::new(2).expect("valid capacity");
        let mut sub = bus.subscribe();

        for i in 0..5 {
            let ev = TriggerEvent::new("heartbeat.tick", TriggerSource::Heartbeat, json!({"i": i}));
            bus.publish(ev);
        }

        let received = sub.recv().await.expect("receives newest retained event");
        assert!(sub.lagged_events() >= 3);
        assert_eq!(received.topic, "heartbeat.tick");
    }
}
