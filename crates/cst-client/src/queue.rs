//! Client projection of the versioned session inbox.

use std::collections::BTreeSet;

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleQueueItem {
    pub id: String,
    pub text: String,
    pub skill: Option<String>,
    pub attachment_ids: Vec<String>,
    pub attachment_env_contexts: Vec<Option<Value>>,
    pub status: String,
    pub delivery: String,
}

impl VisibleQueueItem {
    /// Returns true when this item is an active steering interrupt waiting to preempt or cut in.
    pub fn is_steering(&self) -> bool {
        self.delivery == "steer" && matches!(self.status.as_str(), "delivering" | "pending")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedQueueSnapshot {
    pub version: u64,
    pub paused: bool,
    pub items: Vec<VisibleQueueItem>,
}

impl ParsedQueueSnapshot {
    /// Keeps queued input, active steering interrupts, and failures that the user can recover or remove.
    pub fn from_json(raw: Option<&Value>) -> Self {
        let Some(obj) = raw.and_then(Value::as_object) else {
            return Self::default();
        };
        let version = obj.get("version").and_then(Value::as_u64).unwrap_or(0);
        let paused = obj.get("paused").and_then(Value::as_bool).unwrap_or(false);
        let mut items = Vec::new();
        if let Some(arr) = obj.get("items").and_then(Value::as_array) {
            for item in arr {
                let status = item
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let delivery = item
                    .get("delivery")
                    .and_then(Value::as_str)
                    .unwrap_or("queue")
                    .to_owned();
                let is_steering =
                    delivery == "steer" && matches!(status.as_str(), "delivering" | "pending");
                let visible = status == "failed"
                    || is_steering
                    || (status == "pending" && delivery != "direct");
                if !visible {
                    continue;
                }
                let Some(id) = item
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                else {
                    continue;
                };
                let images_iter = item
                    .get("images")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten();
                let mut attachment_ids = Vec::new();
                let mut attachment_env_contexts = Vec::new();
                for image in images_iter {
                    if let Some(img_id) = image.get("id").and_then(Value::as_str) {
                        attachment_ids.push(img_id.to_owned());
                        attachment_env_contexts.push(image.get("envContext").cloned());
                    }
                }
                items.push(VisibleQueueItem {
                    id: id.to_owned(),
                    text: item
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    skill: item
                        .get("skill")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    attachment_ids,
                    attachment_env_contexts,
                    status,
                    delivery,
                });
            }
        }
        items.sort_by_key(|item| if item.is_steering() { 0u8 } else { 1u8 });
        Self {
            version,
            paused,
            items,
        }
    }

    pub fn has_steering(&self) -> bool {
        self.items.iter().any(VisibleQueueItem::is_steering)
    }

    pub fn without_committed_ids(&self, committed: &BTreeSet<String>) -> Self {
        if committed.is_empty() {
            return self.clone();
        }
        Self {
            version: self.version,
            paused: self.paused,
            items: self
                .items
                .iter()
                .filter(|item| !committed.contains(&item.id))
                .cloned()
                .collect(),
        }
    }

    /// Drops `delivering` items whose `clientMessageId` is already present in committed session messages/entries.
    pub fn without_committed_messages(&self, messages: &[Value], entries: &[Value]) -> Self {
        if !self.items.iter().any(|item| item.status == "delivering") {
            return self.clone();
        }
        let mut committed = BTreeSet::new();
        for msg in messages {
            if let Some(cmid) = msg.get("clientMessageId").and_then(Value::as_str) {
                committed.insert(cmid.to_owned());
            }
        }
        for entry in entries {
            let msg = entry.get("message").unwrap_or(entry);
            if let Some(cmid) = msg.get("clientMessageId").and_then(Value::as_str) {
                committed.insert(cmid.to_owned());
            }
        }
        self.without_committed_ids(&committed)
    }

    pub fn reorderable_ids(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|i| i.status == "pending" && i.delivery == "queue")
            .map(|i| i.id.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_keeps_failed_direct_inputs_visible_but_out_of_reorder() {
        let raw = serde_json::json!({"version": 3, "items": [
            {"id": "failed", "status": "failed", "delivery": "direct", "uncertain": true, "text": "恢复"},
            {"id": "direct", "status": "pending", "delivery": "direct"},
            {"id": "queued", "status": "pending", "delivery": "queue"},
            {"id": "done", "status": "delivered", "delivery": "queue"}
        ]});
        let queue = ParsedQueueSnapshot::from_json(Some(&raw));
        assert_eq!(queue.version, 3);
        assert_eq!(queue.items.len(), 2);
        assert_eq!(queue.items[0].text, "恢复");
        assert_eq!(queue.reorderable_ids(), ["queued"]);
    }

    #[test]
    fn projection_surfaces_delivering_steer_at_top_and_excludes_from_reorder() {
        let raw = serde_json::json!({"version": 5, "items": [
            {"id": "q1", "status": "pending", "delivery": "queue", "text": "第一条"},
            {"id": "s1", "status": "delivering", "delivery": "steer", "text": "立即插队"},
            {"id": "d1", "status": "delivering", "delivery": "direct", "text": "直发"},
            {"id": "q2", "status": "pending", "delivery": "queue", "text": "第二条"}
        ]});
        let queue = ParsedQueueSnapshot::from_json(Some(&raw));
        assert!(queue.has_steering());
        let ids: Vec<&str> = queue.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["s1", "q1", "q2"]);
        assert!(queue.items[0].is_steering());
        assert_eq!(queue.reorderable_ids(), ["q1", "q2"]);

        let committed = BTreeSet::from(["s1".to_owned()]);
        let filtered = queue.without_committed_ids(&committed);
        assert!(!filtered.has_steering());
        assert_eq!(filtered.items.len(), 2);
    }
}
