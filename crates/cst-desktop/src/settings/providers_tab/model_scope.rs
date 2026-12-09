use super::*;

impl ProvidersTabView {
    pub(in crate::settings) fn current_scope(&self) -> Option<ModelScope> {
        (self.observed_models.is_some() || self.scope_saving || self.scope_pending)
            .then(|| self.enabled_scope.clone())
    }

    pub(in crate::settings) fn mirror_external_scope(
        &mut self,
        scope: ModelScope,
        cx: &mut Context<Self>,
    ) {
        if self.scope_saving || self.scope_pending {
            return;
        }
        if self.enabled_scope != scope {
            self.enabled_scope = scope;
            cx.notify();
        }
    }

    pub(super) fn sync_scope_from_snapshot(&mut self) {
        if self.scope_saving || self.scope_pending {
            return;
        }
        let snap = self.client.snapshot();
        let Some(models) = snap.models.as_ref() else {
            return;
        };
        if self
            .observed_models
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, models))
        {
            return;
        }
        self.observed_models = Some(models.clone());
        let next = ModelScope::from_snapshot(models);
        self.confirmed_scope = next.clone();
        if next != self.enabled_scope {
            self.enabled_scope = next;
        }
    }

    fn compute_auto_default(
        &self,
        snap_models: Option<&ModelsSnapshot>,
    ) -> Option<(String, String)> {
        let ready_keys: HashSet<(&str, &str)> = snap_models
            .into_iter()
            .flat_map(|m| &m.models)
            .filter(|m| m.credential_ready && m.catalog_present)
            .map(|m| (m.provider.as_str(), m.id.as_str()))
            .collect();
        let enabled_pairs: Vec<(String, String)> = self
            .enabled_scope
            .model_rows()
            .filter_map(|(_, full_id)| {
                let (prov, mid) = full_id.split_once('/')?;
                ready_keys
                    .contains(&(prov, mid))
                    .then(|| (prov.to_owned(), mid.to_owned()))
            })
            .collect();
        let current_default = snap_models
            .and_then(|m| m.default_model.as_ref())
            .map(|d| (d.provider.clone(), d.id.clone()));
        match (current_default, enabled_pairs.first()) {
            (Some(cur), Some(first)) if !enabled_pairs.contains(&cur) => Some(first.clone()),
            (None, Some(first)) => Some(first.clone()),
            _ => None,
        }
    }

    pub(super) fn toggle_builtin_model_enabled(&mut self, full_id: String, cx: &mut Context<Self>) {
        self.sync_scope_from_snapshot();
        self.enabled_scope.toggle(full_id);
        self.enqueue_scope_save(cx);
    }

    fn enqueue_scope_save(&mut self, cx: &mut Context<Self>) {
        self.scope_revision = self.scope_revision.wrapping_add(1);
        self.scope_pending = true;
        cx.notify();

        if self.scope_saving {
            return;
        }
        self.scope_saving = true;
        let client = self.client.clone();

        cx.spawn(async move |weak, cx| {
            loop {
                let step = weak.update(cx, |this, _| {
                    if !this.scope_pending {
                        return None;
                    }
                    this.scope_pending = false;
                    let rev = this.scope_revision;
                    let scope_snapshot = this.enabled_scope.clone();
                    let patterns = scope_snapshot.patterns();
                    let snap = this.client.snapshot();
                    let auto_default = this.compute_auto_default(snap.models.as_deref());
                    Some((rev, scope_snapshot, patterns, auto_default))
                });
                let Ok(Some((rev, saved_scope, patterns, auto_default))) = step else {
                    let _ = weak.update(cx, |this, cx| {
                        this.scope_saving = false;
                        cx.notify();
                    });
                    break;
                };

                let res = client.set_explicit_model_scope(patterns).await;
                let default_res = if res.is_ok() {
                    if let Some((prov, mid)) = auto_default {
                        Some(client.set_default_model(prov, mid).await)
                    } else {
                        None
                    }
                } else {
                    None
                };

                let action = weak
                    .update(cx, |this, cx| {
                        if res.is_ok() {
                            this.confirmed_scope = saved_scope;
                        }
                        if this.scope_pending || this.scope_revision != rev {
                            return 1u8;
                        }
                        if let Err(err) = res {
                            this.enabled_scope = this.confirmed_scope.clone();
                            this.scope_saving = false;
                            cx.emit(ProvidersTabEvent::ErrorMessage(format!(
                                "保存启用模型范围失败，已自动回滚：{err}"
                            )));
                            cx.notify();
                            return 0u8;
                        }
                        if let Some(Err(err)) = default_res {
                            cx.emit(ProvidersTabEvent::ErrorMessage(format!(
                                "同步默认模型失败：{err}"
                            )));
                        }
                        2u8
                    })
                    .unwrap_or(0);

                if action == 1 {
                    continue;
                }
                if action == 0 {
                    break;
                }

                let refreshed = client.refresh_models(None).await.is_ok();
                let again = weak
                    .update(cx, |this, cx| {
                        if this.scope_pending || this.scope_revision != rev {
                            return true;
                        }
                        this.scope_saving = false;
                        if refreshed {
                            this.sync_scope_from_snapshot();
                        }
                        cx.notify();
                        false
                    })
                    .unwrap_or(false);
                if !again {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn trigger_refresh_models(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = client.refresh_models_catalog().await;
            let _ = client.refresh_models(None).await;
            let _ = weak.update(cx, |_, cx| {
                match res {
                    Ok(_) => cx.emit(ProvidersTabEvent::Notice("模型目录已更新。".into())),
                    Err(err) => cx.emit(ProvidersTabEvent::ErrorMessage(err.to_string())),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
