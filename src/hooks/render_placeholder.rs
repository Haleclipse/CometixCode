//! Maps to: CC `hooks/renderPlaceholder.ts`.
//!
//! Pure placeholder rendering helper for text inputs. The official helper uses
//! chalk.dim/chalk.inverse; Cometix emits equivalent ANSI SGR so callers can
//! render through iocraft `Ansi` without moving placeholder logic into the
//! input component.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlaceholderRender {
    pub rendered_placeholder: Option<String>,
    pub show_placeholder: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlaceholderRenderOptions {
    pub placeholder: Option<String>,
    pub value: String,
    pub show_cursor: bool,
    pub focus: bool,
    pub terminal_focus: bool,
    pub hide_placeholder_text: bool,
}

fn dim(text: &str) -> String {
    format!("\x1b[2m{text}\x1b[22m")
}

fn invert(text: &str) -> String {
    format!("\x1b[7m{text}\x1b[27m")
}

/// Maps to: CC `hooks/renderPlaceholder.ts#renderPlaceholder`.
pub fn render_placeholder(options: PlaceholderRenderOptions) -> PlaceholderRender {
    let mut rendered_placeholder = None;

    if let Some(placeholder) = options.placeholder.as_deref() {
        let rendered = if options.hide_placeholder_text {
            if options.show_cursor && options.focus && options.terminal_focus {
                invert(" ")
            } else {
                String::new()
            }
        } else if options.show_cursor && options.focus && options.terminal_focus {
            if let Some(first) = placeholder.chars().next() {
                let first_len = first.len_utf8();
                format!(
                    "{}{}",
                    invert(&placeholder[..first_len]),
                    dim(&placeholder[first_len..])
                )
            } else {
                invert(" ")
            }
        } else {
            dim(placeholder)
        };
        rendered_placeholder = Some(rendered);
    }

    PlaceholderRender {
        rendered_placeholder,
        show_placeholder: options.value.is_empty() && options.placeholder.is_some(),
    }
}
