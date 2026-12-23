# AI Usage Rust

main.rs owns the AppKit thread and dispatches CLI requests before starting the GUI. look.rs draws the menu bar images and the popover canvas in the Swift 1.7.5 style; pages.rs lays out the usage, settings, connect and detail pages on it. mac.rs owns the monitor and atomic status writes. mac/commands.rs serves local and MCP reads. usage.rs owns request lifetimes. translate.rs isolates capture, key storage, monthly accounting and streaming. update.rs checks releases and invokes the existing pinned installer only from an installed location.

Use `make check` with the Rust toolchain and Xcode Command Line Tools. Keep fixtures independent of real credentials, network, user preferences and clipboard. Never run an unisolated preview alongside the installed app.
