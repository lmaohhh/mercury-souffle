//! A summary is one isolated, tool-free generation on the already resolved route.
//! Do not use the turn driver: renewal, replay, checkpoints and retries belong to a turn.
use super::*;

#[cfg(test)]
mod compaction_opening_tests {
    use super::*;

    #[test]
    fn wire_parity_summary_final_payload_is_responses_only_preserves_source_and_cap() {
        for protocol in [Protocol::OpenAi, Protocol::Anthropic, Protocol::Responses] {
            let mut provider = Provider::new(crate::Config {
                base_url: "http://127.0.0.1:1/v1".into(),
                model: "fixture-model".into(),
                ..Default::default()
            }).unwrap();
            provider.protocol = protocol;
            let source = vec![json!({"role":"user","content":"[CONTEXT COMPACTION] alpha"})];
            let original = source.clone();
            let body = provider.summary_body(&source, Some(128)).unwrap();
            assert_eq!(source, original);
            assert!(body.get("context_management").is_none());
            assert!(body.get("tools").is_none());
            assert!(body.get("previous_response_id").is_none());
            if protocol == Protocol::Responses {
                assert_eq!(body["input"][0]["content"][0]["text"],
                    "[CONTEXT COMPACTION] [ctx-73a7dc48] alpha");
                assert_eq!(body["max_output_tokens"], 128);
            } else {
                assert!(!serde_json::to_string(&body).unwrap().contains("[ctx-"));
            }
        }
    }
}

impl Provider {
    /// Detached preparation belongs only to the selected primary route.
    pub(crate) fn summary_worker(&self) -> Option<Self> {
        if self.fallback_credentials.is_some() {
            return None;
        }
        self.summary_pass()
    }

    /// Foreground preflight may already be on a fallback. Freeze its endpoint,
    /// grant and redaction scope together. A copied pool key would lose its
    /// revocation check, so neither path can use one.
    fn summary_pass(&self) -> Option<Self> {
        if self.pool_member.is_some() {
            return None;
        }
        let keys = self.keys.lock().ok()?.clone();
        // A catalog-only provider does not carry the selected inference key.
        // Check the static binding; never substitute a client or management key.
        let billing = self
            .config
            .inference_billing_key(self.options.provider_group.as_deref())
            .ok()?;
        if billing.is_some() && billing != keys.current.as_deref() {
            return None;
        }
        if self.config.kind.is_commandcode() && self.config.api_key.trim().is_empty() {
            return None;
        }
        if self.renew.is_some() && self.unresolved.is_none() {
            return None;
        }
        if self.unresolved.is_some() && keys.grant.as_deref().is_none_or(str::is_empty) {
            return None;
        }
        let worker = Self {
            client: self.client.clone(),
            config: self.config.clone(),
            compaction: Default::default(),
            protocol: self.protocol,
            endpoint: self.endpoint.clone(),
            options: self.options.clone(),
            renew: None,
            keys: Mutex::new(keys),
            unresolved: self.unresolved.clone(),
            cliproxyapi_route: self.cliproxyapi_route.clone(),
            fallback_credentials: self.fallback_credentials.clone(),
            fallback_lacks_pdf: self.fallback_lacks_pdf,
            pool_member: None,
            clock: self.clock.clone(),
        };
        (worker.route_identity() == self.route_identity()).then_some(worker)
    }

    /// Use an independent generation-options copy even for foreground callers. The
    /// optional budget is exact, never rounded up, retried without a limit or silently
    /// substituted for a stricter configured limit.
    pub(crate) async fn summarize_on_route(
        &self,
        messages: &[Value],
        cap: Option<u64>,
    ) -> Result<(String, ProviderOutput)> {
        let start = tokio::time::Instant::now();
        let mut pass = self
            .summary_pass()
            .context("Summary route is not available")?;
        let body = pass.summary_body(messages, cap)?;
        // build_client's protocol parameter selects only the socket read timeout.
        // Use the long read policy on every wire; the summary clock below owns the
        // shorter first-progress, rolling idle and absolute deadlines.
        pass.client = build_client(&pass.config, &pass.endpoint, Protocol::Responses)?;
        let key = pass.key();
        pass.check_summary_access(&key)?;
        let request = pass.summary_post(&body, &key);
        summary_stream::run(&pass, request, !key.trim().is_empty(), cap, start)
            .await
            .map_err(|error| pass.summary_failure(error))
    }

    fn summary_post(&self, body: &Value, key: &str) -> RequestBuilder {
        // A custom Responses wire can be selected without an API key. Don't
        // manufacture an empty subscription bearer for a local server.
        if self.protocol == Protocol::Responses
            && self.config.kind.is_auto()
            && key.trim().is_empty()
        {
            return self
                .client
                .post(self.endpoint.clone())
                .header("accept", "text/event-stream")
                .json(body);
        }
        self.post(&self.endpoint, body, "text/event-stream", key)
    }

    fn summary_body(&mut self, messages: &[Value], cap: Option<u64>) -> Result<Value> {
        self.summary_limit(cap)?;
        let mut messages = messages.to_vec();
        clear_replay(&mut messages);
        self.redact_fallback_credentials(&mut messages);
        let mut body = self.stream_body(&messages, &[])?;
        self.apply_generation_options(&mut body)?;
        {
            let object = body.as_object_mut().context("Invalid summary request")?;
            for field in [
                "tools",
                "tool_choice",
                "parallel_tool_calls",
                "context_management",
                "previous_response_id",
                "include",
            ] {
                object.remove(field);
            }
        }
        if let Some(limit) = cap {
            let field = match self.protocol {
                Protocol::Responses => "max_output_tokens",
                Protocol::OpenAi if self.options.max_completion_tokens => "max_completion_tokens",
                _ => "max_tokens",
            };
            ensure!(
                body[field].as_u64() == Some(limit),
                "Summary budget is not enforceable"
            );
            if self.protocol == Protocol::OpenAi {
                body["stream_options"] = json!({"include_usage": true});
            }
        }
        // Summary dispatch deliberately bypasses model_request; checkpoints
        // have already been stripped, so stamp only this final owned payload.
        if self.protocol == Protocol::Responses {
            compaction_opening::stamp(&mut body);
        }
        self.ensure_bound_route(&self.endpoint, &body)?;
        Ok(body)
    }

    fn summary_limit(&mut self, cap: Option<u64>) -> Result<()> {
        if is_codex_subscription_url(&self.endpoint) {
            ensure!(
                !self.key().trim().is_empty(),
                "Missing subscription credential"
            );
            ensure!(
                cap.is_none(),
                "Subscription summaries cannot enforce a token budget"
            );
        }
        if let Some(limit) = cap {
            let value = u32::try_from(limit).context("Invalid summary budget")?;
            ensure!(
                value > 0
                    && self
                        .options
                        .max_output_tokens
                        .is_none_or(|max| value <= max)
                    && self
                        .cliproxyapi_route
                        .max_output_tokens
                        .is_none_or(|max| limit <= max),
                "Invalid summary budget for this route"
            );
            self.options.max_output_tokens = Some(value);
        } else if self.protocol == Protocol::Anthropic
            && self.options.max_output_tokens.is_none()
            && self.cliproxyapi_route.max_output_tokens.is_none()
        {
            // Messages requires a maximum even for an unpriced request. Prefer
            // catalog/user limits above; don't inherit the chat body's 8K default.
            self.options.max_output_tokens = Some(64_000);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_cannot_accept_a_priced_cap_or_reuse_a_checkpoint() {
        let provider = Provider::new(Config {
            base_url: "https://chatgpt.com/backend-api/codex".into(),
            model: "fixture".into(),
            api_key: "fixture-subscription".into(),
            ..Default::default()
        })
        .unwrap();
        let mut worker = provider.summary_worker().unwrap();
        let messages = [
            json!({"role":"system","content":"instructions"}),
            json!({"role":"assistant","content":"prior", "_responses_reasoning_order":[
                {"kind":"checkpoint","item":{"type":"compaction","id":"cp_1","encrypted_content":"opaque"}},
                {"kind":"text"}
            ]}),
            json!({"role":"user","content":"request"}),
        ];
        // Only build requests, never contact the endpoint.
        assert!(worker.summary_body(&messages, Some(64)).is_err());
        let body = worker.summary_body(&messages, None).unwrap();
        assert_eq!(body["instructions"], "instructions");
        assert_eq!(body["input"][0]["role"], "assistant");
        assert_eq!(body["input"][1]["role"], "user");
        assert!(!body.to_string().contains("opaque"));
        assert!(body.get("max_output_tokens").is_none());
        assert!(messages[1].to_string().contains("opaque"));
    }
}
