use clap::Parser;
use dove_core::{AccountId, MailboxId, MailboxRole, ServerConfig, settle_roles};
use dove_imap::Connection;

#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    #[arg(short = 'H', long)]
    host: String,

    #[arg(short, long, default_value_t = 993)]
    port: u16,

    #[arg(short, long)]
    email: String,

    #[arg(long, env = "DOVE_PASSWORD", hide_env_values = true)]
    password: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Cli::parse();

    let server = ServerConfig {
        host: args.host,
        port: args.port,
    };
    let mut conn = Connection::connect(&server, &args.email, &args.password).await?;

    println!("Capabilities:");
    for cap in [
        "SPECIAL-USE",
        "LIST-EXTENDED",
        "LIST-STATUS",
        "IDLE",
        "MOVE",
        "CONDSTORE",
        "QRESYNC",
    ] {
        println!("  {cap:<14} {}", if conn.has_capability(cap) { "yes" } else { "no" });
    }

    let folders = conn.list_folders().await?;
    let mut mailboxes: Vec<_> = folders
        .iter()
        .enumerate()
        .map(|(i, f)| f.to_mailbox(MailboxId(i as i64), AccountId(1)))
        .collect();
    settle_roles(&mut mailboxes);

    for (f, m) in folders.iter().zip(mailboxes.iter_mut()) {
        if f.is_selectable() {
            let s = conn.folder_status(&f.name).await?;
            m.total = s.total;
            m.unread = s.unread;
            m.uid_validity = s.uid_validity;
        }
    }

    println!("\nFolders:");
    for (f, m) in folders.iter().zip(&mailboxes) {
        let role = if m.role == MailboxRole::Other {
            "-".to_string()
        } else {
            format!("{:?} ({:?})", m.role, m.role_source)
        };
        println!(
            "  {:<28} {:<20} {:>4}/{:<5} {}",
            f.name,
            role,
            m.unread,
            m.total,
            f.attributes.join(" ")
        );
    }

    conn.logout().await?;
    Ok(())
}