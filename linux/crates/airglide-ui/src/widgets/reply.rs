//! Styled frosted/colored `ReplyView` widget (`Reply.swift` parity) with headline/body/code/table
//! formatting, follow-up chips, copy & reveal-file buttons, and optional PendingReview confirmation.

use std::path::Path;
use std::process::Command;

use airglide_core::presentation::reply::Reply;
use airglide_core::traits::ui::{PendingReviewView, UiCommand};
use gdk4::prelude::*;
use gtk4::prelude::*;
use uuid::Uuid;

use super::glass::rgb_to_css_hex;

/// Parsed reply segment for rich display (prose, fenced code block, or pipe table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyBlock {
    Text(String),
    Code {
        language: Option<String>,
        content: String,
    },
    Table(Vec<Vec<String>>),
}

/// Splits reply text into rich blocks (paragraphs, fenced code blocks, and simple pipe tables).
pub fn parse_reply_blocks(text: &str) -> Vec<ReplyBlock> {
    let mut blocks = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    let mut text_buf: Vec<&str> = Vec::new();

    let flush_text = |buf: &mut Vec<&str>, out: &mut Vec<ReplyBlock>| {
        let joined = buf.join("\n");
        let trimmed = joined.trim();
        if !trimmed.is_empty() {
            out.push(ReplyBlock::Text(trimmed.to_string()));
        }
        buf.clear();
    };

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("```") {
            flush_text(&mut text_buf, &mut blocks);
            let lang = rest.trim();
            let language = if lang.is_empty() {
                None
            } else {
                Some(lang.to_string())
            };
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1; // consume closing ```
            }
            blocks.push(ReplyBlock::Code {
                language,
                content: code_lines.join("\n"),
            });
            continue;
        }
        if trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.matches('|').count() >= 3 {
            flush_text(&mut text_buf, &mut blocks);
            let mut rows = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim();
                if !(t.starts_with('|') && t.ends_with('|')) {
                    break;
                }
                let cells: Vec<String> = t
                    .trim_matches('|')
                    .split('|')
                    .map(|c| c.trim().to_string())
                    .collect();
                let is_separator = cells.iter().all(|c| {
                    !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':' || ch == ' ')
                });
                if !is_separator {
                    rows.push(cells);
                }
                i += 1;
            }
            if !rows.is_empty() {
                blocks.push(ReplyBlock::Table(rows));
            }
            continue;
        }
        text_buf.push(line);
        i += 1;
    }
    flush_text(&mut text_buf, &mut blocks);
    blocks
}

/// Extracts the first existing local file path mentioned in `text` (for "Reveal file").
pub fn extract_local_file_path(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        let cleaned = token
            .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '(' | ')' | ',' | '.' | ';'));
        if cleaned.starts_with('/') && cleaned.len() > 2 && Path::new(cleaned).exists() {
            return Some(cleaned.to_string());
        }
    }
    None
}

/// Frosted/styled Reply card widget.
#[derive(Clone)]
pub struct ReplyView {
    container: gtk4::Box,
}

impl ReplyView {
    /// Builds a styled `ReplyView` card wired to `cmd_tx`.
    pub fn new(
        worker_id: Uuid,
        reply: &Reply,
        pending_review: Option<&PendingReviewView>,
        cmd_tx: async_channel::Sender<UiCommand>,
    ) -> Self {
        let container = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        container.add_css_class("airglide-reply-card");

        // Apply per-reply dynamic style (auto-contrasted ink vs fill from ReplyStyle).
        let scale = reply.style.size();
        let fill_hex = rgb_to_css_hex(reply.style.fill());
        let ink_hex = rgb_to_css_hex(reply.style.ink());
        let font_px = (16.5 * scale).round() as i32;
        let radius_px = (21.0 * scale).round() as i32;
        let weight = if reply.style.bold == Some(true) {
            "700"
        } else {
            "500"
        };
        let font_style = if reply.style.italic == Some(true) {
            "italic"
        } else {
            "normal"
        };

        let dynamic_css = format!(
            ".airglide-reply-card {{ background-color: {fill_hex}; color: {ink_hex}; border-radius: {radius_px}px; font-size: {font_px}px; font-weight: {weight}; font-style: {font_style}; }}"
        );
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(&dynamic_css);
        #[allow(deprecated)]
        container
            .style_context()
            .add_provider(&provider, gtk4::STYLE_PROVIDER_PRIORITY_USER);

        // Top action bar: copy, optional reveal-file, and dismiss (×)
        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        header.set_halign(gtk4::Align::End);

        let copy_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
        copy_btn.add_css_class("airglide-reply-chip");
        copy_btn.set_tooltip_text(Some("Copy reply"));
        let copy_text = reply.text.clone();
        copy_btn.connect_clicked(move |_| {
            if let Some(display) = gdk4::Display::default() {
                display.clipboard().set_text(&copy_text);
            }
        });
        header.append(&copy_btn);

        if let Some(path) = extract_local_file_path(&reply.text) {
            let reveal_btn = gtk4::Button::with_label("Reveal file");
            reveal_btn.add_css_class("airglide-reply-chip");
            reveal_btn.set_tooltip_text(Some(&path));
            reveal_btn.connect_clicked(move |_| {
                let target = Path::new(&path)
                    .parent()
                    .unwrap_or_else(|| Path::new(&path));
                let _ = Command::new("xdg-open").arg(target).spawn();
            });
            header.append(&reveal_btn);
        }

        let dismiss_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        dismiss_btn.add_css_class("airglide-reply-chip");
        dismiss_btn.set_tooltip_text(Some("Dismiss reply"));
        let dismiss_tx = cmd_tx.clone();
        dismiss_btn.connect_clicked(move |_| {
            let _ = dismiss_tx.try_send(UiCommand::DismissReply(worker_id));
        });
        header.append(&dismiss_btn);
        container.append(&header);

        // Scrollable content area for long replies
        let content_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        let blocks = parse_reply_blocks(&reply.text);
        if blocks.is_empty() {
            let lbl = make_body_label(&reply.text);
            content_box.append(&lbl);
        } else {
            for block in blocks {
                match block {
                    ReplyBlock::Text(text) => {
                        let lbl = make_body_label(&text);
                        content_box.append(&lbl);
                    }
                    ReplyBlock::Code { language, content } => {
                        let code_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                        code_box.add_css_class("airglide-reply-code");
                        if let Some(lang) = language {
                            let lang_lbl = gtk4::Label::new(Some(&lang));
                            lang_lbl.set_halign(gtk4::Align::Start);
                            lang_lbl.set_opacity(0.65);
                            code_box.append(&lang_lbl);
                        }
                        let code_lbl = gtk4::Label::new(Some(&content));
                        code_lbl.set_halign(gtk4::Align::Start);
                        code_lbl.set_wrap(true);
                        code_lbl.set_selectable(true);
                        code_box.append(&code_lbl);
                        content_box.append(&code_box);
                    }
                    ReplyBlock::Table(rows) => {
                        let grid = gtk4::Grid::new();
                        grid.set_column_spacing(12);
                        grid.set_row_spacing(4);
                        grid.add_css_class("airglide-reply-code");
                        for (r_idx, row) in rows.iter().enumerate() {
                            for (c_idx, cell) in row.iter().enumerate() {
                                let lbl = gtk4::Label::new(Some(cell));
                                lbl.set_halign(gtk4::Align::Start);
                                lbl.set_selectable(true);
                                if r_idx == 0 {
                                    lbl.add_css_class("heading");
                                }
                                grid.attach(&lbl, c_idx as i32, r_idx as i32, 1, 1);
                            }
                        }
                        content_box.append(&grid);
                    }
                }
            }
        }

        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .propagate_natural_height(true)
            .max_content_height(320)
            .max_content_width((460.0 * scale).min(640.0) as i32)
            .child(&content_box)
            .build();
        container.append(&scroller);

        // Optional pending-review approval bar inside reply card
        if let Some(review) = pending_review {
            let review_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            review_row.set_margin_top(4);
            let title_lbl = gtk4::Label::new(Some(&review.title));
            title_lbl.set_hexpand(true);
            title_lbl.set_halign(gtk4::Align::Start);
            review_row.append(&title_lbl);

            let approve_btn = gtk4::Button::with_label("Allow once");
            approve_btn.add_css_class("airglide-approve-btn");
            let tx_a = cmd_tx.clone();
            approve_btn.connect_clicked(move |_| {
                let _ = tx_a.try_send(UiCommand::Approve);
            });
            review_row.append(&approve_btn);

            let deny_btn = gtk4::Button::with_label("Deny");
            deny_btn.add_css_class("airglide-reply-chip");
            let tx_d = cmd_tx.clone();
            deny_btn.connect_clicked(move |_| {
                let _ = tx_d.try_send(UiCommand::DenyReview);
            });
            review_row.append(&deny_btn);
            container.append(&review_row);
        }

        // Quick follow-up chips (matches local restyle/follow-up capabilities)
        let chips_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        chips_row.set_margin_top(2);
        for (label, prompt) in [
            ("Bigger", "bigger"),
            ("Smaller", "smaller"),
            ("Summarize", "summarize this"),
        ] {
            let chip = gtk4::Button::with_label(label);
            chip.add_css_class("airglide-reply-chip");
            let tx = cmd_tx.clone();
            let prompt_str = prompt.to_string();
            chip.connect_clicked(move |_| {
                let _ = tx.try_send(UiCommand::Submit {
                    text: prompt_str.clone(),
                    spoken: false,
                });
            });
            chips_row.append(&chip);
        }
        container.append(&chips_row);

        Self { container }
    }

    pub fn widget(&self) -> &gtk4::Box {
        &self.container
    }
}

fn make_body_label(text: &str) -> gtk4::Label {
    let lbl = gtk4::Label::new(Some(text));
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_xalign(0.0);
    lbl.set_wrap(true);
    lbl.set_max_width_chars(56);
    lbl.set_selectable(true);
    lbl
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_prose_code_and_tables() {
        let sample =
            "Summary:\n```rust\nfn main() {}\n```\n| Key | Val |\n|---|---|\n| A | 1 |\nDone.";
        let blocks = parse_reply_blocks(sample);
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0], ReplyBlock::Text("Summary:".into()));
        assert_eq!(
            blocks[1],
            ReplyBlock::Code {
                language: Some("rust".into()),
                content: "fn main() {}".into(),
            }
        );
        assert_eq!(
            blocks[2],
            ReplyBlock::Table(vec![
                vec!["Key".into(), "Val".into()],
                vec!["A".into(), "1".into()],
            ])
        );
        assert_eq!(blocks[3], ReplyBlock::Text("Done.".into()));
    }
}
