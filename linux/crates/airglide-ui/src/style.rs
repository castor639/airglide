//! Embedded GTK4 CSS theme for Airglide overlays, frosted glass panels, reply cards,
//! SideDesk workspace, and Movie Studio desk.

use gtk4::gdk;
use tracing::warn;

/// Embedded GTK4 stylesheet.
///
/// Uses valid GTK4 CSS syntax (no unsupported web `@media` queries). Frosted glass surfaces
/// use translucent gradients paired with specular borders and crisp drop shadows; on Hyprland
/// they also benefit from compositor Kawase blur via `layerrule = blur, airglide-panel`.
pub const AIRGLIDE_CSS: &str = r#"
/* =========================================================================
   Transparent overlay windows
   ========================================================================= */

window.airglide-transparent,
window.airglide-transparent > box,
window.airglide-transparent > overlay,
window.airglide-transparent > fixed {
    background-color: transparent;
    background-image: none;
    box-shadow: none;
    border: none;
}

/* =========================================================================
   Frosted Glass Surfaces (Airglide Glass modifier parity)
   ========================================================================= */

.airglide-glass {
    background-image: linear-gradient(155deg, rgba(255, 255, 255, 0.82), rgba(242, 246, 252, 0.64));
    border: 1px solid rgba(255, 255, 255, 0.72);
    box-shadow:
        0 4px 16px rgba(10, 18, 32, 0.16),
        inset 0 1px 0 rgba(255, 255, 255, 0.85);
    color: #0e1729;
}

.airglide-glass-active {
    background-image: linear-gradient(155deg, rgba(255, 255, 255, 0.90), rgba(240, 248, 255, 0.74));
    border: 1px solid rgba(255, 255, 255, 0.92);
    box-shadow:
        0 6px 20px rgba(10, 18, 32, 0.22),
        0 0 0 1.5px rgba(92, 214, 255, 0.45),
        inset 0 1px 0 rgba(255, 255, 255, 0.95);
    color: #0e1729;
}

/* =========================================================================
   Command Panel (Floating Pill & Expanded Input Bar)
   ========================================================================= */

.airglide-panel-root {
    padding: 14px;
    background-color: transparent;
}

.airglide-mark-btn {
    background: transparent;
    border: none;
    box-shadow: none;
    padding: 0;
    min-width: 62px;
    min-height: 62px;
    border-radius: 999px;
    transition: transform 140ms ease-out;
}

.airglide-mark-btn:hover {
    background: transparent;
}

.airglide-close-pill {
    background-color: rgba(16, 18, 24, 0.86);
    color: #ffffff;
    border-radius: 999px;
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    border: 1px solid rgba(255, 255, 255, 0.35);
    box-shadow: 0 2px 6px rgba(0, 0, 0, 0.25);
}

.airglide-close-pill:hover {
    background-color: #111111;
}

.airglide-command-bar {
    border-radius: 24px;
    min-height: 48px;
    padding: 4px 12px 4px 16px;
}

.airglide-command-entry {
    background: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: #0e1729;
    font-size: 15px;
    font-weight: 500;
    caret-color: #0e1729;
    min-height: 36px;
}

.airglide-command-entry:focus-within {
    outline: none;
    box-shadow: none;
}

.airglide-icon-btn {
    background: transparent;
    border: none;
    box-shadow: none;
    color: #182235;
    border-radius: 999px;
    min-width: 30px;
    min-height: 30px;
    padding: 4px;
}

.airglide-icon-btn:hover {
    background-color: rgba(15, 23, 42, 0.08);
}

.airglide-icon-btn.listening {
    background-color: rgba(56, 189, 248, 0.22);
    color: #0369a1;
}

.airglide-icon-btn.muted {
    color: rgba(24, 34, 53, 0.45);
}

.airglide-compact-mic {
    background-color: rgba(255, 255, 255, 0.84);
    border: 1px solid rgba(255, 255, 255, 0.72);
    color: #0e1729;
    box-shadow: 0 2px 8px rgba(10, 18, 32, 0.28);
}

.airglide-compact-mic:hover {
    background-color: rgba(255, 255, 255, 0.96);
}

.airglide-compact-mic.listening {
    background-color: rgba(56, 189, 248, 0.92);
    border-color: rgba(255, 255, 255, 0.90);
    color: #ffffff;
}

.airglide-send-btn {
    background-color: #0e1729;
    color: #ffffff;
    border: none;
    border-radius: 999px;
    min-width: 28px;
    min-height: 28px;
    padding: 0;
}

.airglide-send-btn:hover {
    background-color: #1e293b;
}

.airglide-stop-btn {
    background-color: rgba(15, 18, 24, 0.88);
    color: #ffffff;
    border: none;
    border-radius: 999px;
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    box-shadow: 0 2px 5px rgba(0, 0, 0, 0.22);
}

.airglide-stop-btn:hover {
    background-color: #dc2626;
}

/* =========================================================================
   Status, Pending Review, Worker Lanes & Rules Pills
   ========================================================================= */

.airglide-badge {
    border-radius: 18px;
    padding: 8px 12px;
    font-size: 13.5px;
    font-weight: 500;
}

.airglide-review-badge {
    border-radius: 18px;
    padding: 10px 14px;
}

.airglide-review-title {
    font-weight: 700;
    font-size: 14px;
    color: #0e1729;
}

.airglide-review-detail {
    font-size: 12.5px;
    color: rgba(14, 23, 41, 0.78);
}

/* What waits on a running assistant: its own line, smaller than the caption (StatusPresentation.queueFontSize). */
.airglide-queue-line {
    font-size: 12px;
    font-weight: 500;
}

.airglide-approve-btn {
    background-color: #ffffff;
    color: #0e1729;
    font-weight: 700;
    font-size: 13px;
    border-radius: 999px;
    padding: 5px 12px;
    border: 1px solid rgba(14, 23, 41, 0.14);
    box-shadow: 0 2px 6px rgba(0, 0, 0, 0.10);
}

.airglide-approve-btn:hover {
    background-color: #f1f5f9;
}

.airglide-pause-bar {
    border-radius: 16px;
    padding: 6px 12px;
}

.airglide-rule-pill {
    border-radius: 16px;
    padding: 5px 11px;
    font-size: 12.5px;
    font-weight: 500;
}

.airglide-worker-chip {
    border-radius: 999px;
    padding: 4px 10px;
    font-size: 12px;
    font-weight: 600;
    background-color: rgba(255, 255, 255, 0.72);
    border: 1px solid rgba(15, 23, 42, 0.12);
    color: #1e293b;
}

.airglide-worker-chip.selected {
    background-color: #0e1729;
    color: #ffffff;
    border-color: #0e1729;
}

/* =========================================================================
   Styled Reply Bubble
   ========================================================================= */

.airglide-reply-card {
    border-radius: 21px;
    padding: 10px 16px;
    box-shadow: 0 6px 18px rgba(0, 0, 0, 0.18);
}

.airglide-reply-code {
    font-family: monospace;
    font-size: 13px;
    background-color: rgba(0, 0, 0, 0.16);
    border-radius: 8px;
    padding: 8px 10px;
}

.airglide-reply-chip {
    border-radius: 999px;
    padding: 3px 10px;
    font-size: 12px;
    font-weight: 600;
    background-color: rgba(255, 255, 255, 0.18);
    border: 1px solid rgba(255, 255, 255, 0.25);
}

.airglide-reply-chip:hover {
    background-color: rgba(255, 255, 255, 0.30);
}

/* =========================================================================
   SideDesk Secondary Monitor Card
   ========================================================================= */

.airglide-sidedesk-card {
    background-color: rgba(255, 255, 255, 0.96);
    color: #0e1729;
    border-radius: 24px;
    border: 1px solid rgba(15, 23, 42, 0.10);
    box-shadow: 0 18px 44px rgba(0, 0, 0, 0.24);
    padding: 20px 24px;
}

.airglide-sidedesk-title {
    font-size: 18px;
    font-weight: 700;
    color: #0e1729;
}

.airglide-sidedesk-body {
    font-size: 20px;
    color: #111827;
}

/* =========================================================================
   Permissions & Readiness Badges
   ========================================================================= */

.airglide-status-granted {
    background-color: rgba(34, 197, 94, 0.16);
    color: #15803d;
    border-radius: 999px;
    padding: 3px 10px;
    font-weight: 600;
    font-size: 12px;
}

.airglide-status-warning {
    background-color: rgba(245, 158, 11, 0.18);
    color: #b45309;
    border-radius: 999px;
    padding: 3px 10px;
    font-weight: 600;
    font-size: 12px;
}

.airglide-status-missing {
    background-color: rgba(239, 68, 68, 0.16);
    color: #b91c1c;
    border-radius: 999px;
    padding: 3px 10px;
    font-weight: 600;
    font-size: 12px;
}

.airglide-pill {
    background-color: alpha(currentColor, 0.12);
    border-radius: 999px;
    padding: 1px 5px;
}

.airglide-code-snippet {
    font-family: monospace;
    font-size: 12.5px;
    padding: 10px 12px;
    border-radius: 10px;
    background-color: rgba(15, 23, 42, 0.08);
}

/* =========================================================================
   Movie Studio Dark Desk (#131518)
   ========================================================================= */

.airglide-movie-studio {
    background-color: #131518;
    color: #f1f5f9;
}

.airglide-movie-inspector {
    background-color: #1b1e23;
    border-left: 1px solid rgba(255, 255, 255, 0.08);
    padding: 16px;
}

.airglide-movie-timeline {
    background-color: #16191e;
    border-top: 1px solid rgba(255, 255, 255, 0.08);
    padding: 12px 16px;
}

.airglide-accent-cyan {
    color: #5cd6ff;
}
"#;

/// Installs the embedded Airglide GTK4 stylesheet onto the active display.
pub fn install_css() -> bool {
    let Some(display) = gdk::Display::default() else {
        warn!("No GDK display available; skipping Airglide CSS installation");
        return false;
    };
    let provider = gtk4::CssProvider::new();
    provider.load_from_string(AIRGLIDE_CSS);
    gtk4::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    true
}

/// Validates CSS syntax structurally in headless environments (balanced braces/comments,
/// non-empty rule set, no web-only `@media` queries that GTK4 rejects).
pub fn validate_css_syntax(css: &str) -> Result<usize, String> {
    if css.trim().is_empty() {
        return Err("CSS content is empty".into());
    }
    if css.contains("@media") {
        return Err("GTK4 CSS does not support @media rules".into());
    }

    let bytes = css.as_bytes();
    let mut i = 0;
    let mut depth: i32 = 0;
    let mut rule_blocks: usize = 0;
    let mut in_string: Option<u8> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(quote) = in_string {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == quote {
                in_string = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("unterminated CSS comment".into());
            }
            continue;
        }
        if b == b'"' || b == b'\'' {
            in_string = Some(b);
            i += 1;
            continue;
        }
        if b == b'{' {
            depth += 1;
            rule_blocks += 1;
        } else if b == b'}' {
            depth -= 1;
            if depth < 0 {
                return Err(format!("unexpected closing brace at byte {i}"));
            }
        }
        i += 1;
    }

    if in_string.is_some() {
        return Err("unterminated string literal in CSS".into());
    }
    if depth != 0 {
        return Err(format!(
            "unbalanced braces in CSS (remaining depth: {depth})"
        ));
    }
    if rule_blocks == 0 {
        return Err("no CSS rule blocks found".into());
    }
    Ok(rule_blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_css_is_structurally_valid() {
        let blocks = validate_css_syntax(AIRGLIDE_CSS).expect("embedded CSS should parse cleanly");
        assert!(
            blocks >= 20,
            "expected rich stylesheet, got {blocks} blocks"
        );
        for required in [
            "window.airglide-transparent",
            ".airglide-glass",
            ".airglide-command-bar",
            ".airglide-reply-card",
            ".airglide-sidedesk-card",
            ".airglide-movie-studio",
        ] {
            assert!(
                AIRGLIDE_CSS.contains(required),
                "missing selector {required}"
            );
        }
    }

    #[test]
    fn css_validator_rejects_broken_syntax() {
        assert!(validate_css_syntax("").is_err());
        assert!(validate_css_syntax(".a { color: red;").is_err());
        assert!(validate_css_syntax("@media (prefers-color-scheme: dark) { .a {} }").is_err());
        assert!(validate_css_syntax("/* unclosed").is_err());
    }
}
