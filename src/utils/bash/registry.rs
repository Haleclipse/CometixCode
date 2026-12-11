//! Maps to: CC `utils/bash/registry.ts`: the fig-style command specs the
//! prefix extractors walk, and `getCommandSpec`.
//!
//! CC looks a command up among its own specs (`specs/index.ts`), then tries
//! `import('@withfig/autocomplete/build/<command>.js')`. That package is not
//! a dependency of CC 2.1.88 (`package.json`, `bun.lock`), so the import
//! throws and `loadFigSpec`'s catch gives `null`: only CC's own seven specs
//! are ever found. `shell/specPrefix.ts`'s `DEPTH_RULES` exists for exactly
//! that ("commands whose fig specs aren't available at runtime"). The import
//! is of a bare module name, which Node resolves upward from CC's install,
//! so a host that happens to have the package in an enclosing
//! `node_modules` gets fig's specs; that case is not modelled.

/// Maps to: `CommandSpec` (`:4-10`). `subcommands` is never set by CC's own
/// specs; it stays for the walkers that read it. A subcommand's `name` is a
/// string here, where the walkers also take a list of names
/// (`specPrefix.ts:43-46`, `:171-175`): only fig's specs could have one.
#[derive(Debug)]
pub struct CommandSpec {
    pub name: &'static str,
    pub description: Option<&'static str>,
    pub subcommands: &'static [CommandSpec],
    pub args: SpecArgs,
    pub options: Option<&'static [SpecOption]>,
}

/// `args?: Argument | Argument[]`: whether it is one or a list is read
/// (`specPrefix.ts` `calculateDepth`).
#[derive(Debug)]
pub enum SpecArgs {
    None,
    One(Argument),
    Many(&'static [Argument]),
}

impl SpecArgs {
    /// `toArray(args)`; empty when there are none.
    pub fn as_slice(&self) -> &[Argument] {
        match self {
            SpecArgs::None => &[],
            SpecArgs::One(argument) => std::slice::from_ref(argument),
            SpecArgs::Many(arguments) => arguments,
        }
    }

    pub fn is_some(&self) -> bool {
        !matches!(self, SpecArgs::None)
    }
}

/// Maps to: `Argument` (`:12-21`). The flags are read for their
/// truthiness; `isModule`'s `string` form never appears in CC's specs.
#[derive(Debug)]
pub struct Argument {
    pub name: Option<&'static str>,
    pub description: Option<&'static str>,
    pub is_dangerous: bool,
    pub is_variadic: bool,
    pub is_optional: bool,
    pub is_command: bool,
    pub is_module: bool,
    pub is_script: bool,
}

/// An argument with nothing set, for the specs' `..` updates.
pub const ARGUMENT: Argument = Argument {
    name: None,
    description: None,
    is_dangerous: false,
    is_variadic: false,
    is_optional: false,
    is_command: false,
    is_module: false,
    is_script: false,
};

/// Maps to: `Option` (`:23-28`).
#[derive(Debug)]
pub struct SpecOption {
    pub name: OptionName,
    pub description: Option<&'static str>,
    pub args: SpecArgs,
    pub is_required: bool,
}

/// `name: string | string[]`.
#[derive(Debug)]
pub enum OptionName {
    One(&'static str),
    Many(&'static [&'static str]),
}

impl OptionName {
    /// `Array.isArray(name) ? name.includes(flag) : name === flag`.
    pub fn matches(&self, flag: &str) -> bool {
        match self {
            OptionName::One(name) => *name == flag,
            OptionName::Many(names) => names.contains(&flag),
        }
    }
}

/// Maps to: `loadFigSpec` (`:30-43`): the import of
/// `@withfig/autocomplete/build/<command>.js`, which is not installed, so
/// every call ends in the catch's `null`.
pub fn load_fig_spec(_command: &str) -> Option<&'static CommandSpec> {
    None
}

/// Maps to: `getCommandSpec` (`:44-53`): CC's own spec of that name, else
/// the fig spec.
pub fn get_command_spec(command: &str) -> Option<&'static CommandSpec> {
    super::specs::SPECS
        .iter()
        .copied()
        .find(|spec| spec.name == command)
        .or_else(|| load_fig_spec(command))
}
