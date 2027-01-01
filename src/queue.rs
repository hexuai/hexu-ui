//! The messages the daemon holds for an agent until its turn ends.

use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessage {
    pub id: String,
    /// Its place in the order of delivery.
    pub seq: u64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<Value>,
    pub sender: Sender,
    pub state: SendState,
    #[serde(default)]
    pub provider_switch: Option<ProviderSwitch>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SendState {
    Queued,
    Dispatching,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ProviderSwitch {
    pub provider: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Sender {
    User,
    AgentMessage {
        agent_id: String,
        #[serde(default)]
        title: Option<String>,
    },
    AgentNotification {
        agent_id: String,
        #[serde(default)]
        title: Option<String>,
        event: String,
    },
    ChangeRequestUpdate {
        url: String,
    },
    #[serde(other)]
    Other,
}

/// The queue of the agent on screen, kept current by a subscription.
#[derive(Clone, Debug, Default)]
pub struct MessageQueue {
    pub agent_id: String,
    subscription: String,
    epoch: String,
    seq: u64,
    pub items: Vec<QueuedMessage>,
    /// Nothing is sent until the user sends something.
    pub held: bool,
    /// Messages the daemon was asked to send or give back.
    pub busy: Vec<String>,
}

impl MessageQueue {
    /// Reads the answer to a request for the whole queue.
    pub fn read(agent_id: &str, payload: &Value) -> Option<Self> {
        let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let sync = payload.get("sync")?;
        let snapshot = payload.get("snapshot")?;
        let mut queue = Self {
            agent_id: agent_id.to_owned(),
            subscription: text(payload, "subscriptionId"),
            epoch: text(sync, "epoch"),
            seq: sync.get("headSeq").and_then(Value::as_u64)?,
            held: is_held(snapshot).unwrap_or(false),
            ..Self::default()
        };
        queue.put(snapshot.get("items"));
        Some(queue)
    }

    /// Whether an update is about this queue.
    pub fn is_for(&self, payload: &Value) -> bool {
        !self.subscription.is_empty()
            && payload.get("subscriptionId").and_then(Value::as_str) == Some(self.subscription.as_str())
    }

    /// Applies an update. Returns `false` if one before it is missing, and the queue has to be read
    /// again.
    pub fn apply(&mut self, payload: &Value) -> bool {
        let number = |key: &str| payload.get(key).and_then(Value::as_u64);
        let epoch = payload.get("epoch").and_then(Value::as_str);
        let (Some(previous), Some(seq)) = (number("prevSeq"), number("seq")) else {
            return false;
        };
        if epoch != Some(self.epoch.as_str()) || previous > self.seq {
            return false;
        }
        if seq <= self.seq {
            return true;
        }
        self.seq = seq;
        let Some(event) = payload.get("event") else {
            return true;
        };
        for removal in event.get("removals").and_then(Value::as_array).into_iter().flatten() {
            let id = removal.get("id").and_then(Value::as_str);
            self.items.retain(|item| Some(item.id.as_str()) != id);
        }
        self.put(event.get("upserts"));
        if let Some(held) = is_held(event) {
            self.held = held;
        }
        true
    }

    fn put(&mut self, items: Option<&Value>) {
        for item in items.and_then(Value::as_array).into_iter().flatten() {
            let Some(Ok(item)) = item.get("value").map(QueuedMessage::deserialize) else {
                log::warn!("skipped a queued message that cannot be read");
                continue;
            };
            self.items.retain(|known| known.id != item.id);
            self.items.push(item);
        }
        self.items.sort_by_key(|item| item.seq);
        self.busy.retain(|id| self.items.iter().any(|item| item.id == *id));
    }
}

fn is_held(value: &Value) -> Option<bool> {
    value.get("meta")?.get("held")?.as_bool()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(id: &str, seq: u64) -> Value {
        json!({ "seq": seq, "value": {
            "id": id, "seq": seq, "enqueuedAt": "2026-12-28T00:00:00Z", "text": id,
            "sender": { "kind": "user" }, "held": false, "state": "queued",
        }})
    }

    fn queue() -> MessageQueue {
        let payload = json!({
            "requestId": "r", "subscriptionId": "s", "error": null,
            "sync": { "mode": "snapshot", "epoch": "e", "headSeq": 5 },
            "snapshot": { "items": [message("b", 2), message("a", 1)], "meta": { "held": true } },
        });
        MessageQueue::read("agent", &payload).unwrap()
    }

    fn update(prev: u64, seq: u64, event: Value) -> Value {
        json!({ "subscriptionId": "s", "epoch": "e", "prevSeq": prev, "seq": seq, "event": event })
    }

    fn ids(queue: &MessageQueue) -> Vec<&str> {
        queue.items.iter().map(|item| item.id.as_str()).collect()
    }

    #[test]
    fn a_queue_keeps_the_order_of_delivery() {
        let mut queue = queue();
        assert_eq!((ids(&queue), queue.held), (vec!["a", "b"], true));
        let event = json!({ "upserts": [message("c", 3)], "removals": [{ "id": "a", "seq": 6 }], "meta": { "held": false } });
        assert!(queue.apply(&update(5, 6, event)));
        assert_eq!((ids(&queue), queue.held), (vec!["b", "c"], false));
    }

    #[test]
    fn an_update_that_is_missing_one_asks_for_the_queue_again() {
        let mut queue = queue();
        let event = json!({ "upserts": [message("c", 3)], "removals": [] });
        assert!(!queue.apply(&update(6, 7, event.clone())));
        assert!(queue.apply(&update(4, 5, event)), "one that is known already changes nothing");
        assert_eq!(ids(&queue), ["a", "b"]);
    }

    #[test]
    fn only_updates_of_its_own_subscription_count() {
        let queue = queue();
        assert!(queue.is_for(&json!({ "subscriptionId": "s" })));
        assert!(!queue.is_for(&json!({ "subscriptionId": "t" })));
        assert!(!MessageQueue::default().is_for(&json!({ "subscriptionId": "" })));
    }

    #[test]
    fn every_kind_of_sender_can_be_read() {
        for (sender, expected) in [
            (json!({ "kind": "user" }), Sender::User),
            (
                json!({ "kind": "agent_notification", "agentId": "a", "event": "finished" }),
                Sender::AgentNotification { agent_id: "a".into(), title: None, event: "finished".into() },
            ),
            (json!({ "kind": "change_request_update", "url": "u" }), Sender::ChangeRequestUpdate { url: "u".into() }),
            (json!({ "kind": "new" }), Sender::Other),
        ] {
            assert_eq!(Sender::deserialize(&sender).unwrap(), expected);
        }
    }
}
