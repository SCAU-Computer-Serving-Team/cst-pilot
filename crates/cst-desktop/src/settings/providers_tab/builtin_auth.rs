use super::*;

impl ProvidersTabView {
    pub(super) fn cancel_builtin_oauth_if_pending(&mut self, cx: &mut Context<Self>) {
        if !self.oauth_pending {
            return;
        }
        self.generation += 1;
        self.oauth_pending = false;
        self.oauth_code_hint = None;
        self.oauth_prompt_id = None;
        let flow_id = self.oauth_flow_id.take();
        if let (Some(pid), Some(fid)) = (self.active_provider_id.clone(), flow_id) {
            let client = self.client.clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = client
                        .cancel_auth_flow(pid, "oauth".into(), Some(fid))
                        .await;
                })
                .detach();
        }
    }

    pub(super) fn remove_active_provider_credentials(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.loading || (self.inline_edit_mode && self.revision.is_none()) {
            return;
        }
        let Some(provider) = self.active_provider_id.clone() else {
            return;
        };
        let snap = self.client.snapshot();
        let entry = snap
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == provider));
        let has_cred = entry.is_some_and(|p| p.auth_type.is_some() || p.requires_login);
        let has_url_override = entry.is_some_and(|p| p.configured_base_url.is_some());
        self.saving = true;
        self.key_error = None;
        cx.notify();

        let client = self.client.clone();
        let revision = self.revision.clone();
        let generation = self.generation;
        cx.spawn_in(window, async move |weak, cx| {
            let custom = revision.is_some();
            let res = match revision {
                Some(revision) => client.delete_custom_provider(provider, revision).await,
                None => {
                    let mut r = Ok(Value::Null);
                    if has_cred {
                        r = client.logout_provider(provider.clone()).await;
                    }
                    if r.is_ok() && has_url_override {
                        r = client.patch_provider_endpoint(provider, None).await;
                    }
                    r
                }
            };
            if res.is_ok() {
                let _ = client.refresh_globals().await;
                let _ = client.refresh_models(None).await;
            }
            let _ = weak.update_in(cx, |this, window, cx| {
                this.saving = false;
                cx.notify();
                if this.generation != generation {
                    return;
                }
                match res {
                    Ok(_) => {
                        this.return_to_provider_list(true, window, cx);
                        cx.emit(ProvidersTabEvent::Notice(if custom {
                            "已删除自定义提供商。".into()
                        } else {
                            "已移除服务凭据。".into()
                        }));
                    }
                    Err(err) => {
                        this.confirm_remove = false;
                        this.remove_confirm_kbd_active = false;
                        this.remove_trigger_focus.focus(window, cx);
                        cx.emit(ProvidersTabEvent::ErrorMessage(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn owns_oauth(&self, generation: u64, provider: &str) -> bool {
        self.oauth_pending
            && self.generation == generation
            && self.active_provider_id.as_deref() == Some(provider)
    }

    pub(super) fn start_builtin_oauth(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.oauth_pending || self.inline_edit_mode {
            return;
        }
        let Some(provider) = self.active_provider_id.clone() else {
            return;
        };
        self.oauth_pending = true;
        self.oauth_code_hint = None;
        self.key_error = None;
        cx.notify();

        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let start_res = client
                .start_auth_flow(provider.clone(), "oauth".into(), None)
                .await;
            let flow_id = match start_res {
                Ok(val) => {
                    let fid = val.get("flowId").and_then(Value::as_str).map(str::to_owned);
                    let (current, reused) = weak
                        .update(cx, |this, _| {
                            (
                                this.owns_oauth(generation, &provider),
                                this.owns_oauth(this.generation, &provider),
                            )
                        })
                        .unwrap_or_default();
                    if !current {
                        if !reused && let Some(fid) = fid {
                            let _ = client
                                .cancel_auth_flow(provider, "oauth".into(), Some(fid))
                                .await;
                        }
                        return;
                    }
                    if let Some(url) = val
                        .get("authUrl")
                        .and_then(|a| a.get("url"))
                        .or_else(|| val.get("url"))
                        .or_else(|| val.get("verificationUriComplete"))
                        .or_else(|| val.get("deviceCode").and_then(|d| d.get("verificationUri")))
                        .and_then(Value::as_str)
                    {
                        crate::shell::open_url_in_trusted_browser(url);
                    }
                    let code_hint = val
                        .get("deviceCode")
                        .and_then(|d| d.get("userCode"))
                        .or_else(|| val.get("userCode"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(|s| SharedString::from(format!("授权码：{s}")));

                    let prompt_id = val
                        .get("prompt")
                        .and_then(|p| p.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let _ = weak.update_in(cx, |this, window, cx| {
                        if this.generation == generation {
                            this.oauth_flow_id = fid.clone();
                            this.oauth_code_hint = code_hint;
                            if prompt_id.is_some() && this.oauth_prompt_id != prompt_id {
                                this.oauth_prompt_id = prompt_id;
                                this.oauth_prompt_input.update(cx, |i, cx| {
                                    i.set_value("", window, cx);
                                    i.focus(window, cx);
                                });
                            }
                            cx.notify();
                        }
                    });
                    fid
                }
                Err(err) => {
                    let _ = weak.update(cx, |this, cx| {
                        if this.generation == generation {
                            this.oauth_pending = false;
                            this.key_error = Some(err.to_string().into());
                            cx.notify();
                        }
                    });
                    return;
                }
            };

            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(600))
                    .await;
                let still_alive = weak
                    .update(cx, |this, _| this.owns_oauth(generation, &provider))
                    .unwrap_or(false);
                if !still_alive {
                    return;
                }
                let Ok(st) = client
                    .get_auth_flow_status(provider.clone(), "oauth".into())
                    .await
                else {
                    continue;
                };
                if let Some(ref expected) = flow_id
                    && st
                        .get("flowId")
                        .and_then(Value::as_str)
                        .is_some_and(|actual| actual != expected)
                {
                    let _ = weak.update(cx, |this, cx| {
                        if this.generation == generation {
                            this.oauth_pending = false;
                            this.oauth_code_hint = None;
                            this.oauth_prompt_id = None;
                            this.oauth_flow_id = None;
                            cx.notify();
                        }
                    });
                    break;
                }
                let state = st
                    .get("state")
                    .or_else(|| st.get("status"))
                    .and_then(Value::as_str);
                if matches!(state, Some("succeeded" | "completed" | "done")) {
                    let _ = client.refresh_globals().await;
                    let _ = client.refresh_models(None).await;
                    let _ = weak.update(cx, |this, cx| {
                        if this.generation == generation {
                            this.oauth_pending = false;
                            this.oauth_flow_id = None;
                            this.oauth_code_hint = None;
                            this.oauth_prompt_id = None;
                            cx.emit(ProvidersTabEvent::CredentialsSaved);
                            cx.emit(ProvidersTabEvent::Notice("账号已授权".into()));
                            cx.notify();
                        }
                    });
                    break;
                }
                if matches!(state, Some("failed" | "cancelled" | "idle")) {
                    let msg = st
                        .get("error")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("授权未完成")
                        .to_owned();
                    let _ = weak.update(cx, |this, cx| {
                        if this.generation == generation {
                            this.oauth_pending = false;
                            this.oauth_flow_id = None;
                            this.oauth_code_hint = None;
                            this.oauth_prompt_id = None;
                            this.key_error = Some(msg.into());
                            cx.notify();
                        }
                    });
                    break;
                }
                let next_prompt_id = st
                    .get("prompt")
                    .and_then(|p| p.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let _ = weak.update_in(cx, |this, window, cx| {
                    if this.generation == generation && this.oauth_prompt_id != next_prompt_id {
                        this.oauth_prompt_id = next_prompt_id.clone();
                        if next_prompt_id.is_some() {
                            this.oauth_prompt_input.update(cx, |i, cx| {
                                i.set_value("", window, cx);
                                i.focus(window, cx);
                            });
                        }
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn submit_builtin_oauth_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(provider), Some(flow_id), Some(prompt_id)) = (
            self.active_provider_id.clone(),
            self.oauth_flow_id.clone(),
            self.oauth_prompt_id.clone(),
        ) else {
            return;
        };
        let val = self.oauth_prompt_input.read(cx).value().trim().to_owned();
        if val.is_empty() {
            return;
        }
        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client
                .respond_auth_flow(
                    provider,
                    "oauth".into(),
                    flow_id.clone(),
                    prompt_id.clone(),
                    val,
                )
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if this.generation == generation
                    && this.oauth_flow_id.as_ref() == Some(&flow_id)
                    && this.oauth_prompt_id.as_ref() == Some(&prompt_id)
                {
                    match res {
                        Ok(_) => {
                            this.oauth_prompt_id = None;
                            this.oauth_prompt_input
                                .update(cx, |i, cx| i.set_value("", window, cx));
                        }
                        Err(err) => {
                            this.key_error = Some(err.to_string().into());
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn save_builtin_endpoint(
        &mut self,
        reset_to_default: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.endpoint_saving || self.inline_edit_mode {
            return;
        }
        let Some(provider) = self.active_provider_id.clone() else {
            return;
        };
        let snap = self.client.snapshot();
        let entry = snap
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == provider));
        let default_url = entry
            .and_then(|p| p.default_base_url.clone())
            .unwrap_or_default();
        let payload_url = if reset_to_default {
            self.base_url_input
                .update(cx, |i, cx| i.set_value(default_url.clone(), window, cx));
            if entry.and_then(|p| p.configured_base_url.as_ref()).is_none() {
                self.key_error = None;
                cx.notify();
                return;
            }
            None
        } else {
            let raw = self.base_url_input.read(cx).value().trim().to_owned();
            if raw.is_empty()
                || (!default_url.is_empty()
                    && raw.trim_end_matches('/') == default_url.trim_end_matches('/'))
            {
                None
            } else {
                Some(raw)
            }
        };
        self.endpoint_saving = true;
        self.key_error = None;
        cx.notify();
        let generation = self.generation;
        let client = self.client.clone();
        let provider_for_ui = provider.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client.patch_provider_endpoint(provider, payload_url).await;
            if res.is_ok() {
                let _ = client.refresh_globals().await;
                let _ = client.refresh_models(None).await;
            }
            let _ = weak.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.endpoint_saving = false;
                match res {
                    Ok(_) => {
                        let effective_url = this
                            .client
                            .snapshot()
                            .auth_providers
                            .as_ref()
                            .and_then(|list| list.iter().find(|p| p.id == provider_for_ui))
                            .and_then(|p| {
                                p.configured_base_url
                                    .clone()
                                    .or_else(|| p.default_base_url.clone())
                            })
                            .unwrap_or_default();
                        this.base_url_input
                            .update(cx, |i, cx| i.set_value(effective_url, window, cx));
                        cx.emit(ProvidersTabEvent::Notice("地址已保存".into()));
                    }
                    Err(ClientError::BadRequest { message, .. }) => {
                        this.key_error = Some(if message.is_empty() {
                            "地址无效".into()
                        } else {
                            message.into()
                        });
                    }
                    Err(err) => {
                        this.key_error = Some(err.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn save_builtin_api_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.inline_edit_mode {
            return;
        }
        let Some(provider) = self.active_provider_id.clone() else {
            return;
        };
        let is_cf_workers = provider == "cloudflare-workers-ai";
        let is_cf_gateway = provider == "cloudflare-ai-gateway";
        let already_configured = self
            .client
            .snapshot()
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == provider))
            .and_then(|p| p.configured)
            == Some(true);
        let account_id = if is_cf_workers || is_cf_gateway {
            let v = self.account_id_input.read(cx).value().trim().to_owned();
            if v.is_empty() && !already_configured {
                self.key_error = Some("缺少 Account ID".into());
                cx.notify();
                return;
            }
            (!v.is_empty()).then_some(v)
        } else {
            None
        };
        let gateway_id = if is_cf_gateway {
            let v = self.gateway_id_input.read(cx).value().trim().to_owned();
            if v.is_empty() && !already_configured {
                self.key_error = Some("缺少 Gateway ID".into());
                cx.notify();
                return;
            }
            (!v.is_empty()).then_some(v)
        } else {
            None
        };
        let raw_key = self.read_key(cx);
        if raw_key.is_empty() {
            self.key_error = Some("请输入要更新的 API Key。".into());
            cx.notify();
            return;
        }
        self.key_error = None;
        let snap = self.client.snapshot();
        let entry = snap
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == provider));
        let endpoint_mode = entry.and_then(|p| p.endpoint_mode.as_deref()).unwrap_or(
            if is_cf_workers || is_cf_gateway {
                "cloudflare_template"
            } else if matches!(
                provider.as_str(),
                "opencode-go" | "opencode" | "openrouter" | "fireworks"
            ) {
                "multi_endpoint"
            } else if matches!(
                provider.as_str(),
                "cstoa"
                    | "openai-codex"
                    | "github-copilot"
                    | "google-gemini-cli"
                    | "google-antigravity"
            ) {
                "managed_oauth"
            } else {
                "single"
            },
        );
        let base_url = if endpoint_mode == "single" {
            let b = self.base_url_input.read(cx).value().trim().to_owned();
            let def = entry
                .and_then(|p| p.default_base_url.as_deref())
                .unwrap_or("");
            let has_override = entry
                .and_then(|p| p.configured_base_url.as_deref())
                .is_some();
            if !b.is_empty() && b.trim_end_matches('/') != def.trim_end_matches('/') {
                Some(b)
            } else if has_override && !def.is_empty() {
                Some(def.to_owned())
            } else {
                None
            }
        } else {
            None
        };
        self.saving = true;
        cx.notify();

        let generation = self.generation;
        let client = self.client.clone();
        let provider_for_ui = provider.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client
                .save_provider_api_key_with_cloudflare(
                    provider, raw_key, base_url, account_id, gateway_id,
                )
                .await;
            if res.is_ok() {
                let _ = client.refresh_globals().await;
                let _ = client.refresh_models(None).await;
            }
            let _ = weak.update_in(cx, |this, window, cx| {
                this.saving = false;
                cx.notify();
                if this.generation != generation {
                    return;
                }
                match res {
                    Ok(_) => {
                        this.clear_key(window, cx);
                        this.editing_key = false;
                        let effective_url = this
                            .client
                            .snapshot()
                            .auth_providers
                            .as_ref()
                            .and_then(|list| list.iter().find(|p| p.id == provider_for_ui))
                            .and_then(|p| {
                                p.configured_base_url
                                    .clone()
                                    .or_else(|| p.default_base_url.clone())
                            })
                            .unwrap_or_default();
                        this.base_url_input
                            .update(cx, |i, cx| i.set_value(effective_url, window, cx));
                        cx.emit(ProvidersTabEvent::CredentialsSaved);
                        cx.emit(ProvidersTabEvent::Notice("服务凭据已保存。".into()));
                    }
                    Err(ClientError::BadRequest { message, .. }) => {
                        this.key_error = Some(if message.is_empty() {
                            "凭据格式无效，请检查后重试。".into()
                        } else {
                            message.into()
                        });
                    }
                    Err(_) => cx.emit(ProvidersTabEvent::ErrorMessage(
                        "保存凭据失败，请重试。".into(),
                    )),
                }
            });
        })
        .detach();
    }

    pub(super) fn test_builtin_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.testing_connection || self.saving {
            return;
        }
        let Some(provider) = self.active_provider_id.clone() else {
            return;
        };
        let raw_key = self.read_key(cx);
        let key_opt = (!raw_key.is_empty()).then_some(raw_key);
        let is_cf_workers = provider == "cloudflare-workers-ai";
        let is_cf_gateway = provider == "cloudflare-ai-gateway";
        let account_id = if is_cf_workers || is_cf_gateway {
            let v = self.account_id_input.read(cx).value().trim().to_owned();
            (!v.is_empty()).then_some(v)
        } else {
            None
        };
        let gateway_id = if is_cf_gateway {
            let v = self.gateway_id_input.read(cx).value().trim().to_owned();
            (!v.is_empty()).then_some(v)
        } else {
            None
        };
        let snap = self.client.snapshot();
        let entry = snap
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == provider));
        let endpoint_mode = entry
            .and_then(|p| p.endpoint_mode.as_deref())
            .unwrap_or("single");
        let base_url = if endpoint_mode == "single" {
            let b = self.base_url_input.read(cx).value().trim().to_owned();
            (!b.is_empty()).then_some(b)
        } else {
            None
        };
        self.key_error = None;
        self.testing_connection = true;
        cx.notify();

        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client
                .test_provider_connection(
                    Some(provider),
                    None,
                    base_url,
                    key_opt,
                    account_id,
                    gateway_id,
                )
                .await;
            let _ = weak.update_in(cx, |this, _window, cx| {
                this.testing_connection = false;
                if this.generation != generation {
                    cx.notify();
                    return;
                }
                match res {
                    Ok(probe) if probe.ok => {
                        this.key_error = None;
                        cx.emit(ProvidersTabEvent::Notice(format!(
                            "{}（{} ms）",
                            probe.message, probe.latency_ms
                        )));
                    }
                    Ok(probe) => {
                        let msg = if probe.message.is_empty() {
                            "连接测试失败，请检查密钥与服务地址。".to_owned()
                        } else {
                            probe.message
                        };
                        this.key_error = Some(msg.into());
                    }
                    Err(err) => {
                        this.key_error = Some(err.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn read_key(&self, cx: &gpui::App) -> Zeroizing<String> {
        let input = Zeroizing::new(self.api_key_input.read(cx).text().to_string());
        Zeroizing::new(input.trim().to_owned())
    }
}

#[cfg(test)]
mod auth_tests {
    use super::*;

    #[gpui::test]
    fn cancelled_and_replaced_oauth_starts_are_stale(cx: &mut gpui::TestAppContext) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = ClientHandle::for_snapshot_test(rt.handle(), Default::default());
        cx.update(gpui_kit::init);
        let win = cx.open_window(gpui::size(px(900.0), px(720.0)), move |window, cx| {
            ProvidersTabView::new(client, ScrollHandle::new(), window, cx)
        });
        win.update(cx, |tab, _, cx| {
            tab.active_provider_id = Some("test".into());
            tab.oauth_pending = true;
            let generation = tab.generation;
            assert!(tab.owns_oauth(generation, "test"));
            tab.cancel_builtin_oauth_if_pending(cx);
            assert!(!tab.owns_oauth(generation, "test"));
            tab.oauth_pending = true;
            assert!(!tab.owns_oauth(generation, "test"));
            assert!(!tab.owns_oauth(tab.generation, "other"));
        })
        .unwrap();
    }
}
