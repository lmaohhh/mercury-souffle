//! Pace transcript text and reasoning. Corrections, receipts and snapshots retain wire order.
use super::remote::Update;
use iced::futures::{SinkExt, Stream, StreamExt};
use std::time::Duration;
use tokio::{sync::watch, time::Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Visible,
    Hidden,
    LiveVoice,
}

impl Mode {
    fn delay(self) -> Duration {
        match self {
            Self::Visible => Duration::from_millis(40),
            Self::Hidden => Duration::from_millis(250),
            Self::LiveVoice => Duration::ZERO,
        }
    }
}

pub(super) fn paced(
    source: impl Stream<Item = Update> + Send,
    mut mode: watch::Receiver<Mode>,
) -> impl Stream<Item = Update> + Send {
    iced::stream::channel(8, async move |mut out| {
        let mut source = std::pin::pin!(source);
        let mut pending = Vec::new();
        let mut started = Instant::now();
        loop {
            let delay = mode.borrow_and_update().delay();
            let next = if pending.is_empty() {
                source.next().await
            } else {
                tokio::select! {
                    biased;
                    _ = tokio::time::sleep_until(started + delay) => {
                        if out.send(Update::Deltas(std::mem::take(&mut pending))).await.is_err() { break; }
                        continue;
                    }
                    changed = mode.changed() => {
                        if changed.is_err() { break; }
                        continue;
                    }
                    frame = source.next() => frame,
                }
            };
            match next {
                // Reply text and reasoning both render per token, so both ride the pacing window.
                Some(Update::Event(frame)) if matches!(frame["type"].as_str(),
                    Some("message.delta" | "reasoning.delta" | "thinking.delta")) => {
                    if pending.is_empty() {
                        started = Instant::now();
                    }
                    pending.push(frame);
                    if pending.len() < 128 && *mode.borrow() != Mode::LiveVoice {
                        continue;
                    }
                }
                Some(
                    update @ (Update::PolicyChanged | Update::AccessWithdrawn | Update::SignedOut),
                ) => {
                    pending.clear();
                    if out.send(update).await.is_err() {
                        break;
                    }
                    continue;
                }
                other => {
                    if !pending.is_empty()
                        && out
                            .send(Update::Deltas(std::mem::take(&mut pending)))
                            .await
                            .is_err()
                    {
                        break;
                    }
                    let Some(update) = other else { break };
                    if out.send(update).await.is_err() {
                        break;
                    }
                    continue;
                }
            }
            if out
                .send(Update::Deltas(std::mem::take(&mut pending)))
                .await
                .is_err()
            {
                break;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::futures::{channel::mpsc, poll};
    use serde_json::json;

    fn text(s: &str) -> Update {
        Update::Event(json!({"type":"message.delta","payload":{"text":s}}))
    }

    #[tokio::test(start_paused = true)]
    async fn hidden_text_flushes_in_order_before_a_receipt_and_immediately_for_live_voice() {
        let (mut tx, source) = mpsc::channel(8);
        let (mode, rx) = watch::channel(Mode::Hidden);
        let mut output = Box::pin(paced(source, rx));
        tx.send(text("one")).await.unwrap();
        assert!(poll!(output.next()).is_pending());
        tx.send(text("two")).await.unwrap();
        tx.send(Update::Event(json!({"type":"message.complete"})))
            .await
            .unwrap();
        let Some(Update::Deltas(rows)) = output.next().await else {
            panic!("missing deltas")
        };
        assert_eq!(
            rows.iter()
                .map(|r| r["payload"]["text"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert!(
            matches!(output.next().await, Some(Update::Event(v)) if v["type"] == "message.complete")
        );
        tx.send(text("voice")).await.unwrap();
        assert!(poll!(output.next()).is_pending());
        mode.send(Mode::LiveVoice).unwrap();
        assert!(matches!(output.next().await, Some(Update::Deltas(rows)) if rows.len() == 1));
        mode.send(Mode::Hidden).unwrap();
        tx.send(text("pending")).await.unwrap();
        tx.send(Update::AccessWithdrawn).await.unwrap();
        assert!(matches!(output.next().await, Some(Update::AccessWithdrawn)));
        assert_eq!(Mode::Visible.delay(), Duration::from_millis(40));
        assert_eq!(Mode::Hidden.delay(), Duration::from_millis(250));
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_batch_of_hidden_text_is_not_held_for_the_delay() {
        let (mut tx, source) = mpsc::channel(8);
        let (_mode, rx) = watch::channel(Mode::Hidden);
        let mut output = Box::pin(paced(source, rx));
        tokio::spawn(async move {
            for _ in 0..128 { tx.send(text("x")).await.unwrap(); }
            std::future::pending::<()>().await;
        });
        let batch = tokio::time::timeout(Duration::from_millis(200), output.next()).await;
        assert!(matches!(batch, Ok(Some(Update::Deltas(rows))) if rows.len() == 128));
    }

    #[tokio::test(start_paused = true)]
    async fn reasoning_deltas_ride_the_same_pacing_window() {
        let (mut tx, source) = mpsc::channel(8);
        let (_mode, rx) = watch::channel(Mode::Hidden);
        let mut output = Box::pin(paced(source, rx));
        let reasoning = |text: &str| {
            Update::Event(json!({"type":"reasoning.delta","payload":{"text":text}}))
        };
        tx.send(reasoning("one")).await.unwrap();
        assert!(poll!(output.next()).is_pending(), "reasoning waits for the window like reply text");
        tx.send(text("two")).await.unwrap();
        tx.send(reasoning("three")).await.unwrap();
        // A non-paced frame flushes the window first, kinds intact and in order.
        tx.send(Update::Event(json!({"type":"message.start"}))).await.unwrap();
        let Some(Update::Deltas(rows)) = output.next().await else {
            panic!("missing deltas")
        };
        assert_eq!(
            rows.iter().map(|row| row["type"].as_str().unwrap()).collect::<Vec<_>>(),
            ["reasoning.delta", "message.delta", "reasoning.delta"]
        );
        assert!(matches!(output.next().await, Some(Update::Event(v)) if v["type"] == "message.start"));
    }
}
