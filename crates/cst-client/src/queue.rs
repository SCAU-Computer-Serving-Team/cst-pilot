//! Client projection of the versioned session inbox.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleQueueItem {
    pub id: String,
    pub text: String,
    pub skill: Option<String>,
    pub attachment_ids: Vec<String>,
    pub status: String,
    pub delivery: String,
    pub uncertain: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedQueueSnapshot {
    pub version: u64,
    pub paused: bool,
    pub items: Vec<VisibleQueueItem>,
}

impl ParsedQueueSnapshot {
    /// Parses `session.queue` JSON and filters `visibleQueueItems` identically to `conversation-parts.ts`.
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
                let uncertain = item
                    .get("uncertain")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let visible = status == "failed"
                    || (status == "delivering" && uncertain)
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
                    attachment_ids: item
                        .get("images")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|image| {
                            image.get("id").and_then(Value::as_str).map(str::to_owned)
                        })
                        .collect(),
                    status,
                    delivery,
                    uncertain,
                    error: item.get("error").and_then(Value::as_str).map(str::to_owned),
                });
            }
        }
        Self {
            version,
            paused,
            items,
        }
    }

    pub fn reorderable_ids(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|i| i.status == "pending" && i.delivery == "queue")
            .map(|i| i.id.clone())
            .collect()
    }
}
