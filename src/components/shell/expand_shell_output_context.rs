//! Maps to: CC `components/shell/ExpandShellOutputContext.tsx:1-32`.

use iocraft::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExpandShellOutputContext(pub bool);

#[derive(Default, Props)]
pub struct ExpandShellOutputProviderProps {
    pub children: Vec<AnyElement<'static>>,
}

#[component]
pub fn ExpandShellOutputProvider(
    props: &mut ExpandShellOutputProviderProps,
) -> impl Into<AnyElement<'static>> {
    let children = props.children.drain(..).collect::<Vec<_>>();
    element! {
        ContextProvider(value: Context::owned(ExpandShellOutputContext(true))) {
            #(children)
        }
    }
}

pub fn use_expand_shell_output(hooks: &mut Hooks) -> bool {
    hooks
        .try_use_context::<ExpandShellOutputContext>()
        .is_some_and(|context| context.0)
}
