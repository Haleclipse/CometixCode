//! Maps to: CC `components/design-system/Ratchet.tsx`.
//! Main-screen-safe height ratchet seam. The official component measures its
//! child and locks to the largest observed height; Rust callers can keep that
//! state with `ratchet_next_min_height` and pass the resulting `min_height`.

use iocraft::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RatchetLock {
    #[default]
    Always,
    Offscreen,
}

pub fn ratchet_next_min_height(current: u32, measured: u32, rows: u32) -> u32 {
    current.max(measured.min(rows))
}

#[derive(Default, Props)]
pub struct RatchetProps {
    pub lock: RatchetLock,
    pub min_height: Option<u32>,
    pub is_visible: bool,
    pub children: Vec<AnyElement<'static>>,
}

#[component]
pub fn Ratchet(props: &mut RatchetProps) -> impl Into<AnyElement<'static>> {
    let engaged = matches!(props.lock, RatchetLock::Always)
        || (matches!(props.lock, RatchetLock::Offscreen) && !props.is_visible);
    let children = props.children.drain(..).collect::<Vec<_>>();

    element! {
        View(
            flex_direction: FlexDirection::Column,
            min_height: if engaged { props.min_height.unwrap_or(0) } else { 0u32 },
        ) {
            #(children)
        }
    }
}
