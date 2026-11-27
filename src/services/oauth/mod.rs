//! OAuth service owners mirrored from CC `services/oauth/`.
//!
//! `client.ts`, `crypto.ts`, `getOauthProfile.ts` and `auth-code-listener.ts`
//! are ported: the authorize URL, the code exchange, the token refresh with
//! its profile enrichment, the profile, roles and stored account, and the
//! API key. The login orchestration (`index.ts`, the CLI handlers' token
//! installation) remains an explicit seam. Source-shaped preparation stays
//! available while the single
//! user-authorized L2 constant in `constants/oauth.rs` keeps final OAuth
//! credential side effects default-closed at their source-owned outlets.

pub mod auth_code_listener;
pub mod client;
pub mod crypto;
pub mod get_oauth_profile;
