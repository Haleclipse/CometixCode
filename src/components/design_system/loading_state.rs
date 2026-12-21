//! Maps to: CC `components/design-system/LoadingState.tsx`.
//! Main-screen loading row: spinner glyph, message, and optional subtitle.

use crate::components::spinner::Spinner;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct LoadingStateProps {
    pub message: String,
    pub bold: bool,
    pub dim_color: bool,
    pub subtitle: Option<String>,
}

#[component]
pub fn LoadingState(props: &LoadingStateProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let color = if props.dim_color {
        Some(theme.inactive)
    } else {
        None
    };

    // CC `:56-63`: the message and subtitle Texts take Ink's default `wrap`;
    // the Spinner is fixed-width, so the message is the row's only shrinking
    // child and folds in what is left of the line.
    element! {
        View(flex_direction: FlexDirection::Column, flex_shrink: 0.0f32) {
            View(flex_direction: FlexDirection::Row, flex_shrink: 0.0f32) {
                Spinner
                Text(
                    content: format!(" {}", props.message),
                    color: color,
                    weight: if props.bold { Weight::Bold } else { Weight::Normal },
                    wrap: TextWrap::Wrap,
                )
            }
            #(props.subtitle.as_ref().map(|subtitle| element! {
                Text(content: subtitle.clone(), color: theme.inactive, wrap: TextWrap::Wrap)
            }))
        }
    }
}
