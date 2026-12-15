//! Client projection of the versioned session inbox.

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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedQueueSnapshot {
    pub version: u64,
    pub paused: bool,
    pub items: Vec<VisibleQueueItem>,
}

impl ParsedQueueSnapshot {
    /// Keeps queued input and failures that the user can recover or remove.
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
                let visible = status == "failed" || (status == "pending" && delivery != "direct");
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

#[cfg(test)]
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
