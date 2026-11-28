//! Maps to: CC `cli/handlers/` — the subcommand handlers `main.tsx` loads
//! lazily. `auth.ts` is ported (the token installation and the `claude auth`
//! handlers); the port has no subcommand dispatch yet (`cli/parse.rs`
//! recognizes the names only), so the handlers have no caller.

pub mod auth;
