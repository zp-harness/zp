use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use zp_ai::{AssistantMessageEvent as Event, EventSink, StopReason, Usage, UserContent};

use super::SessionHost;
use zp_agent::AcpTurn;

pub(super) fn blocks(input: &[UserContent]) -> Vec<Value> {
    input
        .iter()
        .map(|part| match part {
            UserContent::Text(text) => json!({"type":"text","text":text.text}),
            UserContent::Image(image) => {
                json!({"type":"image","data":image.data,"mimeType":image.mime_type})
            }
        })
        .collect()
}

#[derive(PartialEq, Clone, Copy)]
enum Block {
    Text,
    Thought,
}

pub(super) struct Response<'a> {
    sink: &'a mut EventSink,
    host: &'a SessionHost,
    turn: &'a AcpTurn,
    open: Option<(Block, usize)>,
}

impl<'a> Response<'a> {
    pub fn new(sink: &'a mut EventSink, host: &'a SessionHost, turn: &'a AcpTurn) -> Self {
        Self {
            sink,
            host,
            turn,
            open: None,
        }
    }

    fn close(&mut self) {
        if let Some((kind, index)) = self.open.take() {
            self.sink.emit(match kind {
                Block::Text => Event::TextEnd { index },
                Block::Thought => Event::ThinkingEnd {
                    index,
                    signature: None,
                },
            });
        }
    }

    fn chunk(&mut self, kind: Block, delta: &str) {
        if delta.is_empty() {
            return;
        }
        let index = match self.open {
            Some((current, index)) if current == kind => index,
            _ => {
                self.close();
                let index = self.sink.next_index();
                self.sink.emit(match kind {
                    Block::Text => Event::TextStart { index },
                    Block::Thought => Event::ThinkingStart {
                        index,
                        redacted: false,
                    },
                });
                self.open = Some((kind, index));
                index
            }
        };
        self.sink.emit(match kind {
            Block::Text => Event::TextDelta {
                index,
                delta: delta.into(),
            },
            Block::Thought => Event::ThinkingDelta {
                index,
                delta: delta.into(),
            },
        });
    }

    pub fn update(&mut self, update: &Value) {
        let text = update["content"]["text"].as_str().unwrap_or_default();
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => self.chunk(Block::Text, text),
            Some("agent_thought_chunk") => self.chunk(Block::Thought, text),
            // The agent already executes these. Never enqueue them as ZP tool calls.
            Some("tool_call") => {
                if let Some(title) = update["title"].as_str() {
                    self.chunk(Block::Thought, &format!("\n{title}\n"));
                }
            }
            _ => {}
        }
    }

    pub async fn permission(&self, params: &Value) -> Value {
        let option = |kind: &str| {
            params["options"]
                .as_array()?
                .iter()
                .find(|option| option["kind"] == kind)?["optionId"]
                .as_str()
        };
        let allow = !self.turn.planning
            && option("allow_once").is_some()
            && self
                .host
                .approve(params["toolCall"].clone(), &self.turn.cancel)
                .await;
        match option(if allow { "allow_once" } else { "reject_once" }) {
            Some(id) => json!({"outcome":"selected","optionId":id}),
            None => json!({"outcome":"cancelled"}),
        }
    }

    pub fn finish(mut self, result: &Value) -> Result<StopReason> {
        self.close();
        if let Some(usage) = result.get("usage") {
            let count = |key: &str| usage[key].as_u64().unwrap_or_default();
            self.sink.emit(Event::Usage {
                usage: Usage {
                    input: count("inputTokens"),
                    output: count("outputTokens"),
                    cache_read: count("cachedReadTokens"),
                    cache_write: count("cachedWriteTokens"),
                    reasoning: count("thoughtTokens"),
                    total_tokens: count("totalTokens"),
                    ..Default::default()
                },
            });
        }
        match result["stopReason"].as_str() {
            Some("end_turn") => {
                ensure!(
                    !self.sink.message().text().trim().is_empty(),
                    "agent returned no answer"
                );
                Ok(StopReason::Stop)
            }
            Some("max_tokens") => Ok(StopReason::Length),
            Some("cancelled") => Ok(StopReason::Aborted),
            other => bail!("agent stopped: {}", other.unwrap_or("missing stop reason")),
        }
    }
}
