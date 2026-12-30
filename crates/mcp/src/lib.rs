//! MCP over Streamable HTTP. Revision 2026-07-28 and the three before it.
#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]
#![deny(missing_docs)]

mod call;
mod discover;
mod endpoint;
mod older;
mod sse;
mod wire;

pub use call::{Content, Report, call};
pub use discover::{Found, Tool, discover};
pub use endpoint::Endpoint;
pub use older::Link;
pub use wire::{Broken, Http, MAX_BYTES, Object, Reply, Request};

/// Exclude control characters, format characters, default-ignorable code points,
/// and the blank Braille pattern.
pub fn visible(c: char) -> bool {
    !c.is_control()
        && !matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}'
            | '\u{70f}' | '\u{890}'..='\u{891}' | '\u{8e2}' | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}'
            | '\u{110bd}' | '\u{110cd}' | '\u{13430}'..='\u{1343f}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}'
        )
}

/// One line of server text for a diagnostic on screen or in the model's input.
pub fn line(text: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    let mut left = 2000;
    for c in text.chars() {
        if c.is_whitespace() || c.is_control() {
            space = !out.is_empty();
        } else if visible(c) {
            let needed = 1 + usize::from(space);
            if left < needed {
                out.push_str(" (truncated)");
                break;
            }
            if space {
                out.push(' ');
                space = false;
            }
            out.push(c);
            left -= needed;
        }
    }
    out
}
