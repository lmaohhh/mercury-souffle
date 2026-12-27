//! A summary is one isolated, tool-free generation on the already resolved route.
//! Do not use the turn driver: renewal, replay, checkpoints and retries belong to a turn.
use super::*;

impl Provider {
    /// Freeze the selected endpoint, wire, group, current credential and catalog facts
    /// together. A fallback or pool member is not the user's selected primary, and a
    /// detached job cannot carry a pool member's revocation check by copying its key.
    pub(crate) fn summary_worker(&self) -> Option<Self> {
        if self.pool_member.is_some() || self.fallback_credentials.is_some() {
            return None;
        }
        let keys = self.keys.lock().ok()?.clone();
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
            fallback_credentials: None,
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
        let mut pass = self.summary_worker().context("Summary route is not available")?;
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
        if self.protocol == Protocol::Responses && self.config.kind.is_auto() && key.trim().is_empty() {
            return self.client.post(self.endpoint.clone()).header("accept", "text/event-stream").json(body);
        }
        self.post(&self.endpoint, body, "text/event-stream", key)
    }

    fn summary_body(&mut self, messages: &[Value], cap: Option<u64>) -> Result<Value> {
        self.summary_limit(cap)?;
        let mut messages = messages.to_vec();
        clear_replay(&mut messages);
        let mut body = self.stream_body(&messages, &[])?;
        self.apply_generation_options(&mut body)?;
        if self.protocol == Protocol::Responses {
            body.as_object_mut().context("Invalid summary request")?.remove("parallel_tool_calls");
        }
        if let Some(limit) = cap {
            let field = match self.protocol {
                Protocol::Responses => "max_output_tokens",
                Protocol::OpenAi if self.options.max_completion_tokens => "max_completion_tokens",
                _ => "max_tokens",
            };
            ensure!(body[field].as_u64() == Some(limit), "Summary budget is not enforceable");
            if self.protocol == Protocol::OpenAi {
                body["stream_options"] = json!({"include_usage": true});
            }
        }
        self.ensure_bound_route(&self.endpoint, &body)?;
        Ok(body)
    }

    fn summary_limit(&mut self, cap: Option<u64>) -> Result<()> {
        if is_codex_subscription_url(&self.endpoint) {
            ensure!(!self.key().trim().is_empty(), "Missing subscription credential");
            ensure!(cap.is_none(), "Subscription summaries cannot enforce a token budget");
        }
        if let Some(limit) = cap {
            let value = u32::try_from(limit).context("Invalid summary budget")?;
            ensure!(value > 0 && self.options.max_output_tokens.is_none_or(|max| value <= max)
                && self.cliproxyapi_route.max_output_tokens.is_none_or(|max| limit <= max),
                "Invalid summary budget for this route");
            self.options.max_output_tokens = Some(value);
        } else if self.protocol == Protocol::Anthropic && self.options.max_output_tokens.is_none()
            && self.cliproxyapi_route.max_output_tokens.is_none()
        {
            // Messages requires a maximum even for an unpriced request. Prefer
            // catalog/user limits above; don't inherit the chat body's 8K default.
            self.options.max_output_tokens = Some(64_000);
        }
        Ok(())
    }
}
