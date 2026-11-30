fn main() {
    // Fast-path busybox dispatch for brush's bundled uutils coreutils
    // (`milkshake-terminal --invoke-bundled <util> [args...]`).
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == brush_shell::bundled::DISPATCH_FLAG)
    {
        brush_shell::bundled::install_default_providers();
        if let Some(code) = brush_shell::bundled::maybe_dispatch() {
            std::process::exit(code);
        }
    }

    // Embedded brush interactive shell mode spawned inside the PTY.
    if std::env::var_os("MILKSHAKE_BRUSH_MODE").is_some() {
        // Clear the marker so child processes spawned by the shell don't
        // re-enter brush mode if they execute this binary.
        unsafe {
            std::env::remove_var("MILKSHAKE_BRUSH_MODE");
        }
        brush_shell::entry::run();
        return;
    }

    milkshake_terminal::main();
}
