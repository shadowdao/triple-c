//! Turning a pty's output into plain text: terminal control sequences
//! stripped as a stream, and the small helpers the interactive sign-in flows
//! (`claude setup-token`, `gh auth login`) share.

use std::time::Duration;

/// Pause between typing into an interactive CLI's prompt and pressing Enter.
///
/// The CLI's prompt reads a multi-byte chunk as a paste, and a `\r` inside a
/// paste is swallowed with it rather than submitting. Code and Enter in one
/// write therefore fill the prompt and submit nothing, and the flow waits out
/// its 15-minute timeout. Measured against 2.1.283 under a pty: 20 ms apart
/// already submits reliably; this leaves headroom for the extra hops through
/// Docker's exec socket, which can merge writes that arrive close together.
pub(crate) const SUBMIT_ENTER_DELAY: Duration = Duration::from_millis(250);

/// Length in bytes of the UTF-8 character starting with `b`.
fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b >> 5 == 0b110 {
        2
    } else if b >> 4 == 0b1110 {
        3
    } else if b >> 3 == 0b11110 {
        4
    } else {
        1
    }
}

/// CSI final bytes that move the cursor. Claude Code's TUI lays text out by
/// jumping to a column (`ESC [ 9 G`) instead of emitting spaces, so deleting
/// these outright would weld neighbouring words together — which at best
/// garbles the URL the user has to read, and at worst welds a preceding word
/// onto the token and makes the parser reject it. They become a space instead:
/// a separator can never fabricate or destroy a match.
const CURSOR_MOVE_FINALS: &[u8] = b"ABCDEFGHd";

/// Escape intermediates that introduce a **three**-byte sequence: `ESC`, the
/// intermediate, then one final byte.
///
/// Claude Code prefixes every repaint frame with `ESC ( B` (designate ASCII as
/// G0). Treating that as a two-byte escape — which is what "anything else is two
/// bytes" did — consumed `ESC (` and emitted the `B` as ordinary text. Mostly
/// that was a stray letter in the transcript; landing immediately before a
/// token it would have glued `B` onto `sk-ant-oat01-…` and made
/// `parse_setup_token` reject a perfectly good credential.
const ESCAPE_INTERMEDIATES: &[u8] = b"()*+-./#%";

/// Largest OSC 8 target this will carry. Real authorize URLs are ~350
/// characters (measured: 346 against 2.1.226); anything past a few kilobytes is
/// not a link, and the frontend's own relay cap is 8192.
pub(crate) const MAX_LINK_LENGTH: usize = 8192;

/// Cap on undrained OSC 8 targets, so a container printing hyperlinks in a loop
/// cannot grow [`AnsiStripper`] without bound. The caller drains after every
/// chunk, so reaching this means something pathological is happening.
const MAX_PENDING_LINKS: usize = 32;

/// Pull the link target out of an OSC 8 payload — everything between `ESC ]`
/// and the terminator.
///
/// Shape: `8;<params>;<uri>`, e.g. `8;id=1umaq0e;https://claude.com/…`. The
/// closing half of a hyperlink is `8;;` and so yields `None`, as does any other
/// OSC (window title, the URL relay's own OSC 7777, …).
fn osc8_target(payload: &[u8]) -> Option<String> {
    let payload = std::str::from_utf8(payload).ok()?;
    let rest = payload.strip_prefix("8;")?;
    let uri = &rest[rest.find(';')? + 1..];
    if uri.is_empty() || uri.len() > MAX_LINK_LENGTH {
        return None;
    }
    Some(uri.to_string())
}

/// Strip terminal control sequences from the front of `bytes`, stopping at the
/// first incomplete sequence or truncated character. Returns the clean text, any
/// OSC 8 link targets found, and how many bytes were consumed.
fn strip_ansi_prefix(bytes: &[u8]) -> (String, Vec<String>, usize) {
    let mut out = String::with_capacity(bytes.len());
    let mut links: Vec<String> = Vec::new();
    let mut i = 0usize;

    let consumed = 'scan: loop {
        if i >= bytes.len() {
            break 'scan i;
        }
        match bytes[i] {
            0x1b => {
                if i + 1 >= bytes.len() {
                    break 'scan i;
                }
                match bytes[i + 1] {
                    // CSI: parameter/intermediate bytes, then a final 0x40..=0x7e.
                    b'[' => {
                        let mut j = i + 2;
                        while j < bytes.len() && !(0x40..=0x7e).contains(&bytes[j]) {
                            j += 1;
                        }
                        if j >= bytes.len() {
                            break 'scan i;
                        }
                        if CURSOR_MOVE_FINALS.contains(&bytes[j]) {
                            out.push(' ');
                        }
                        i = j + 1;
                    }
                    // OSC: runs until BEL or ST (ESC \).
                    b']' => {
                        let payload_start = i + 2;
                        let mut j = payload_start;
                        let payload_end;
                        loop {
                            if j >= bytes.len() {
                                break 'scan i;
                            }
                            if bytes[j] == 0x07 {
                                payload_end = j;
                                j += 1;
                                break;
                            }
                            if bytes[j] == 0x1b {
                                if j + 1 >= bytes.len() {
                                    break 'scan i;
                                }
                                if bytes[j + 1] == b'\\' {
                                    payload_end = j;
                                    j += 2;
                                    break;
                                }
                            }
                            j += 1;
                        }
                        // The one part of an OSC worth keeping: the hyperlink
                        // target, which is the only contiguous copy of the
                        // sign-in URL the CLI emits.
                        if let Some(uri) = osc8_target(&bytes[payload_start..payload_end]) {
                            links.push(uri);
                        }
                        i = j;
                    }
                    // Three-byte escapes: charset designation and friends.
                    b if ESCAPE_INTERMEDIATES.contains(&b) => {
                        if i + 2 >= bytes.len() {
                            break 'scan i;
                        }
                        i += 3;
                    }
                    // Two-byte escapes (keypad mode, index, …).
                    _ => i += 2,
                }
            }
            // A repaint returns to column 0. Turn that into a line break so the
            // old frame's trailing text cannot be glued onto the new frame's
            // leading text — which could otherwise fabricate a "token". A run of
            // CRs immediately before a LF is just the pty's ONLCR translation,
            // so it collapses into that single LF rather than blank lines.
            b'\r' => {
                let mut j = i;
                while j < bytes.len() && bytes[j] == b'\r' {
                    j += 1;
                }
                if j >= bytes.len() {
                    break 'scan i;
                }
                if bytes[j] != b'\n' {
                    out.push('\n');
                }
                i = j;
            }
            b'\n' => {
                out.push('\n');
                i += 1;
            }
            b'\t' => {
                out.push('\t');
                i += 1;
            }
            0x00..=0x1f | 0x7f => i += 1,
            b => {
                let len = utf8_len(b);
                if i + len > bytes.len() {
                    break 'scan i;
                }
                if let Ok(s) = std::str::from_utf8(&bytes[i..i + len]) {
                    out.push_str(s);
                }
                i += len;
            }
        }
    };

    (out, links, consumed)
}

/// Cap on the bytes [`AnsiStripper`] will hold waiting for a control sequence
/// to terminate.
///
/// [`strip_ansi_prefix`] stops at the first *incomplete* sequence and the
/// remainder is carried to the next chunk — which is correct while the
/// sequence really is going to end, and unbounded when it never does. A single
/// `ESC ]` with no BEL and no ST swallows everything the container prints for
/// the rest of the 15-minute `SETUP_TIMEOUT`, and the buffer grows with it;
/// `transcript` and `SecretRedactor::pending` are both already capped, so
/// this was the one remaining way to make the flow eat memory. Generous enough
/// that no legitimate sequence comes close (OSC 8 hyperlinks are the longest
/// thing Claude Code emits, in the low hundreds of bytes).
const MAX_ANSI_CARRY: usize = 64 * 1024;

/// Stateful wrapper around [`strip_ansi_prefix`] that carries an incomplete
/// trailing sequence over to the next chunk.
#[derive(Default)]
pub(crate) struct AnsiStripper {
    carry: Vec<u8>,
    /// OSC 8 link targets seen since the last [`AnsiStripper::take_links`].
    /// Kept out of the return value so every existing caller and test of
    /// `push` keeps reading as "bytes in, visible text out".
    links: Vec<String>,
}

impl AnsiStripper {
    pub(crate) fn push(&mut self, chunk: &[u8]) -> String {
        self.carry.extend_from_slice(chunk);
        let (mut out, links, consumed) = strip_ansi_prefix(&self.carry);
        self.record_links(links);
        self.carry.drain(..consumed);

        // Past the cap the leading sequence is not going to terminate. Drop
        // its introducer and re-strip: the bytes behind it are then treated as
        // ordinary text rather than discarded, so a token hiding inside a
        // runaway OSC still reaches the parser. Dropping one byte per
        // overflowing chunk is enough — the cap can only be re-crossed by a
        // fresh chunk, which re-enters here.
        if self.carry.len() > MAX_ANSI_CARRY {
            log::warn!(
                "the command emitted an unterminated control sequence \
                 longer than {} bytes — treating it as text",
                MAX_ANSI_CARRY
            );
        }
        while self.carry.len() > MAX_ANSI_CARRY {
            self.carry.drain(..1);
            let (more, links, consumed) = strip_ansi_prefix(&self.carry);
            self.record_links(links);
            self.carry.drain(..consumed);
            out.push_str(&more);
        }

        out
    }

    fn record_links(&mut self, links: Vec<String>) {
        for link in links {
            if self.links.len() >= MAX_PENDING_LINKS {
                break;
            }
            self.links.push(link);
        }
    }

    /// Hand over the hyperlink targets seen so far and forget them.
    pub(crate) fn take_links(&mut self) -> Vec<String> {
        std::mem::take(&mut self.links)
    }
}

/// Append `chunk` to `buf`, keeping no more than `cap` bytes of the tail.
pub(crate) fn push_capped_tail(buf: &mut String, chunk: &str, cap: usize) {
    buf.push_str(chunk);
    if buf.len() <= cap {
        return;
    }
    let cut = buf.len() - cap;
    let cut = (cut..buf.len())
        .find(|i| buf.is_char_boundary(*i))
        .unwrap_or(buf.len());
    buf.drain(..cut);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unterminated_control_sequence_cannot_grow_the_carry_without_bound() {
        let mut s = AnsiStripper::default();
        // An OSC introducer with no BEL and no ST. `strip_ansi_prefix` cannot
        // know it has ended, so every byte after it is carried — for the whole
        // 15-minute timeout, if nothing caps it.
        let mut seen = s.push(b"\x1b]8;id=1;");
        for _ in 0..40 {
            seen.push_str(&s.push(&vec![b'A'; 4096]));
        }
        assert!(
            s.carry.len() <= MAX_ANSI_CARRY,
            "carry grew to {} bytes",
            s.carry.len()
        );
        assert!(!seen.is_empty(), "the withheld text must be released, not dropped");
    }
}
