/// Detects common destructive or privilege-escalating shell command patterns.
///
/// This is an application-layer heuristic used to require explicit approval even in
/// `workspace-auto` mode (and never replaces OS-level sandboxing).
pub fn detect_destructive_command(command: &str) -> Option<&'static str> {
    let normalized = command
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();

    if normalized.contains("rm -rf")
        || normalized.contains("rm -fr")
        || normalized.contains("rm --recursive")
        || (normalized.contains("rm ") && normalized.contains(" -r") && normalized.contains(" -f"))
    {
        return Some("recursive forced deletion (rm -rf)");
    }
    if normalized.contains("git push --force")
        || normalized.contains("git push -f ")
        || normalized.ends_with("git push -f")
        || normalized.contains("git push --force-with-lease")
    {
        return Some("force push (git push --force)");
    }
    if normalized.contains("git reset --hard") {
        return Some("hard reset (git reset --hard)");
    }
    if normalized.contains("git clean -f") || normalized.contains("git clean -fd") {
        return Some("forced clean (git clean -f)");
    }
    if command
        .split_whitespace()
        .collect::<Vec<_>>()
        .windows(3)
        .any(|w| {
            w[0].eq_ignore_ascii_case("git") && w[1].eq_ignore_ascii_case("branch") && w[2] == "-D"
        })
    {
        return Some("forced branch deletion (git branch -D)");
    }
    if normalized.contains("mkfs") {
        return Some("filesystem formatting (mkfs)");
    }
    if normalized.contains("dd if=") {
        return Some("raw disk write (dd if=)");
    }
    if normalized.contains("chmod -r") {
        return Some("recursive permission change (chmod -R)");
    }
    if normalized.contains("chown -r") {
        return Some("recursive ownership change (chown -R)");
    }
    if normalized.contains("shutdown") || normalized.contains("reboot") {
        return Some("system power command (shutdown/reboot)");
    }
    if normalized.starts_with("sudo ")
        || normalized.contains(" sudo ")
        || normalized.contains(";sudo ")
        || normalized.contains("&&sudo ")
    {
        return Some("privilege escalation (sudo)");
    }
    if normalized.contains("kill -9") {
        return Some("forced process kill (kill -9)");
    }
    None
}
