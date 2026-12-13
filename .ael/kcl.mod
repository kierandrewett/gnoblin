[package]
name = "gnoblin"
edition = "v0.13.3"
version = "0.1.0"

[dependencies]
ael = { path = ".gen/ael" }
packs = { path = ".gen/packs" }

[ael]
ignore = ["crates/gnoblin-core-impl/fixtures/**", "crates/gnoblin-object/fixtures/**", "crates/gnoblin-std-impl/fixtures/**", "eslint.config.mjs", "infra/site/eslint.config.js", "infra/site/src/app.d.ts", "infra/site/vite.config.ts"]
