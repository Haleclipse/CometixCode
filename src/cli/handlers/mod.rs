//! Maps to: CC `cli/handlers/` — the subcommand handlers `main.tsx` loads
//! lazily. Only `auth.ts`'s token installation is ported; the port has no
//! subcommand dispatch yet (`cli/parse.rs` recognizes the names only).

pub mod auth;
