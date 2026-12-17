//! Requests to an outside terminal, and the answers that wait behind
//! them.
//!
//! A pane's program may ask for something tmux does not know itself: a
//! palette entry the program never set (OSC 4), or the clipboard (OSC 52
//! with the get-clipboard option on request). The parser then leaves a
//! request, which its owner sends on to the terminal of the client that
//! was used last. Until that terminal answers, every other answer for
//! the program is held back in the same queue, so the program gets its
//! answers in the order it asked. A request that gets no answer within
//! half a second is given up, and what waited behind it is sent.
//!
//! The queue only keeps the order. Which client is asked, and how the
//! terminal's answer becomes the answer for the program, is the owner's
//! business.

use super::{InputConfig, InputEffect, InputEnd, InputHost, InputParser};

/// How long a request waits for the terminal's answer, in milliseconds.
pub const REQUEST_TIMEOUT: u64 = 500;

/// What a request asks the outside terminal for.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RequestKind {
    /// A palette entry (OSC 4).
    Palette,
    /// The clipboard (OSC 52).
    Clipboard,
}

/// An entry of the queue.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Entry {
    /// A request the terminal has not answered.
    Outside(RequestKind),
    /// An answer for the program, held back to keep the order.
    Held(Vec<u8>),
}

/// One entry with what its answer needs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Request {
    /// The request's number, never used twice by a parser.
    id: u64,
    entry: Entry,
    /// When it was made, in milliseconds.
    t: u64,
    /// How the sequence that asked ended. The answer ends the same way.
    end: InputEnd,
    /// The palette entry asked for.
    idx: i32,
}

/// What leaves the queue, in order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Released {
    /// An answer that was held back: write it to the program.
    Reply(Vec<u8>),
    /// The request the terminal has answered now. The owner writes the
    /// program's answer from the terminal's.
    Answered {
        /// The request's number.
        id: u64,
        /// What it asked for.
        kind: RequestKind,
        /// The palette entry asked for.
        idx: i32,
        /// How the program's sequence ended.
        end: InputEnd,
    },
    /// A request that gets no answer any more. The owner forgets it.
    Dropped {
        /// The request's number.
        id: u64,
    },
}

impl InputParser {
    /// Whether requests or held answers are waiting. While they are, the
    /// owner calls [`InputParser::expire_requests`] ten times a second.
    pub fn has_requests(&self) -> bool {
        !self.requests.is_empty()
    }

    /// An answer for the program: sent now, or held back when requests
    /// are waiting (`input_reply` with its add argument).
    pub(super) fn reply_bytes<H: InputHost>(&mut self, host: &mut H, reply: Vec<u8>) {
        log_debug!("input_reply: {}", String::from_utf8_lossy(&reply));
        if self.requests.is_empty() {
            self.effects.push(InputEffect::Reply(reply));
        } else {
            self.push_request(Entry::Held(reply), 0, host.now());
        }
    }

    /// An answer the owner made for the program. Returns it when it can
    /// be sent now. Holds it back and returns None when requests are
    /// waiting.
    pub fn hold_reply(&mut self, reply: Vec<u8>, now: u64) -> Option<Vec<u8>> {
        if self.requests.is_empty() {
            return Some(reply);
        }
        self.push_request(Entry::Held(reply), 0, now);
        None
    }

    /// Asks the outside terminal for something, when the screen is a
    /// pane's. The request joins the queue at once, so that answers
    /// after it wait, and the owner hears of it as an effect. It either
    /// sends the question to a terminal or, when there is none to ask,
    /// calls [`InputParser::cancel_request`].
    pub(super) fn request<H: InputHost>(
        &mut self,
        kind: RequestKind,
        idx: i32,
        cfg: &InputConfig,
        host: &mut H,
    ) {
        if !cfg.has_pane {
            return;
        }
        let id = self.push_request(Entry::Outside(kind), idx, host.now());
        self.effects.push(InputEffect::Request { id, kind, idx });
    }

    fn push_request(&mut self, entry: Entry, idx: i32, now: u64) -> u64 {
        let id = self.next_request;
        self.next_request += 1;
        self.requests.push(Request {
            id,
            entry,
            t: now,
            end: self.input_end,
            idx,
        });
        id
    }

    /// Takes back a request that could not be sent to any terminal, as
    /// if it had never been made. Returns the answers that were held back
    /// only because of it, to be written now.
    pub fn cancel_request(&mut self, id: u64) -> Vec<Vec<u8>> {
        let Some(pos) = self.requests.iter().position(|r| r.id == id) else {
            return Vec::new();
        };
        self.requests.remove(pos);
        // With something still waiting before it the answers after it
        // would have been held back anyway.
        if pos != 0 {
            return Vec::new();
        }
        let held = self
            .requests
            .iter()
            .take_while(|r| matches!(r.entry, Entry::Held(_)))
            .count();
        self.requests
            .drain(..held)
            .filter_map(|r| match r.entry {
                Entry::Held(reply) => Some(reply),
                Entry::Outside(_) => None,
            })
            .collect()
    }

    /// The terminal answered request `id`. Everything up to it leaves
    /// the queue, and so do the answers held back behind it up to the
    /// next request: held answers are sent, the request is answered, and
    /// older requests before it are given up (`input_request_reply`).
    pub fn answer_request(&mut self, id: u64) -> Vec<Released> {
        let mut out = Vec::new();
        if !self.requests.iter().any(|r| r.id == id) {
            return out;
        }

        let mut complete = false;
        let mut taken = 0;
        for r in &self.requests {
            match &r.entry {
                Entry::Held(reply) => out.push(Released::Reply(reply.clone())),
                Entry::Outside(_) if complete => break,
                Entry::Outside(kind) if r.id == id => {
                    out.push(Released::Answered {
                        id,
                        kind: *kind,
                        idx: r.idx,
                        end: r.end,
                    });
                    complete = true;
                }
                Entry::Outside(_) => out.push(Released::Dropped { id: r.id }),
            }
            taken += 1;
        }
        self.requests.drain(..taken);
        out
    }

    /// Gives up every request older than half a second at `now` and
    /// sends the held answers that old (the request timer).
    pub fn expire_requests(&mut self, now: u64) -> Vec<Released> {
        let mut out = Vec::new();
        self.requests.retain(|r| {
            if r.t >= now.saturating_sub(REQUEST_TIMEOUT) {
                return true;
            }
            out.push(match &r.entry {
                Entry::Held(reply) => Released::Reply(reply.clone()),
                Entry::Outside(_) => Released::Dropped { id: r.id },
            });
            false
        });
        out
    }

    /// Forgets request `id` without an answer, when its client is gone
    /// or the terminal answered something else. What waits behind it
    /// stays until it is answered or too old.
    pub fn remove_request(&mut self, id: u64) {
        self.requests.retain(|r| r.id != id);
    }

    /// Forgets every request and held answer, when the parser goes.
    pub fn clear_requests(&mut self) {
        self.requests.clear();
    }
}
