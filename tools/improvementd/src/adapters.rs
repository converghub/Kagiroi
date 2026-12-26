use std::path::Path;

pub fn print_serve_result(dry_run: bool, db: &Path, artifacts_dir: &Path) {
    if dry_run {
        println!(
            "improvementd serve (dry-run): db={} artifacts_dir={}",
            db.display(),
            artifacts_dir.display()
        );
    } else {
        println!(
            "improvementd serve: initialized db={} artifacts_dir={}",
            db.display(),
            artifacts_dir.display()
        );
    }
}

pub fn print_ping() {
    println!(
        "{{\"ok\":true,\"service\":\"improvementd\",\"method\":\"mcp.ping\",\"result\":\"pong\"}}"
    );
}
