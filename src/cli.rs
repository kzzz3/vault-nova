use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use rpassword::prompt_password;
use zeroize::Zeroizing;

use crate::password;
use crate::vault::{self, Entry, current_timestamp, normalize_notes, resolve_default_vault_path};

#[derive(Parser)]
#[command(name = "vault-cli", version, about = "Vault Nova CLI")]
struct Cli {
    #[arg(long, global = true)]
    vault: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Initialize a new encrypted vault
    Init,
    /// Add or update an entry
    Add(AddArgs),
    /// Show one entry
    Get(GetArgs),
    /// List all saved entries
    List,
    /// Delete one or more entries
    Delete(DeleteArgs),
    /// Generate a strong random password
    Generate(GenerateArgs),
}

#[derive(Args)]
struct AddArgs {
    service: String,
    username: String,
    #[arg(short, long)]
    password: Option<String>,
    #[arg(short, long)]
    notes: Option<String>,
}

#[derive(Args)]
struct GetArgs {
    service: String,
    #[arg(short, long)]
    username: Option<String>,
    #[arg(long)]
    show_password: bool,
}

#[derive(Args)]
struct DeleteArgs {
    service: String,
    #[arg(short, long)]
    username: Option<String>,
}

#[derive(Args)]
struct GenerateArgs {
    #[arg(short, long, default_value_t = 20)]
    length: usize,
    #[arg(long)]
    no_numbers: bool,
    #[arg(long)]
    no_symbols: bool,
}

pub fn run() -> Result<()> {
    let cli = Cli::parse();
    let vault_path = cli.vault.unwrap_or_else(resolve_default_vault_path);

    match cli.command {
        Command::Init => init_vault(&vault_path),
        Command::Add(args) => add_entry(&vault_path, args),
        Command::Get(args) => get_entry(&vault_path, args),
        Command::List => list_entries(&vault_path),
        Command::Delete(args) => delete_entry(&vault_path, args),
        Command::Generate(args) => {
            let generated =
                password::generate_password(args.length, !args.no_numbers, !args.no_symbols)?;
            println!("{generated}");
            Ok(())
        }
    }
}

fn init_vault(vault_path: &Path) -> Result<()> {
    let master_password = prompt_secret("Set master password: ")?;
    if master_password.trim().is_empty() {
        bail!("master password cannot be empty")
    }

    let confirm_password = prompt_secret("Confirm master password: ")?;
    if master_password.as_str() != confirm_password.as_str() {
        bail!("passwords do not match")
    }

    vault::create_new(vault_path, &master_password)?;
    println!("Initialized encrypted vault at {}", vault_path.display());
    Ok(())
}

fn add_entry(vault_path: &Path, args: AddArgs) -> Result<()> {
    let service = args.service.trim().to_string();
    let username = args.username.trim().to_string();
    if service.is_empty() || username.is_empty() {
        bail!("service and username are required")
    }

    let master_password = prompt_secret("Master password: ")?;
    let mut unlocked = vault::open(vault_path, &master_password)?;

    let secret = match args.password {
        Some(password) => Zeroizing::new(password),
        None => prompt_secret("Entry password: ")?,
    };
    if secret.is_empty() {
        bail!("entry password cannot be empty")
    }

    let updated_at = current_timestamp()?;
    let created_new = unlocked.data.upsert_entry(
        service.clone(),
        username.clone(),
        secret.as_str().to_string(),
        normalize_notes(args.notes),
        updated_at,
        None,
    );

    vault::save_with_key(vault_path, &unlocked.key, &unlocked.salt, &unlocked.data)?;

    if created_new {
        println!("Added entry for {service} / {username}");
    } else {
        println!("Updated entry for {service} / {username}");
    }
    Ok(())
}

fn get_entry(vault_path: &Path, args: GetArgs) -> Result<()> {
    let service = args.service.trim();
    let username_filter = args
        .username
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let master_password = prompt_secret("Master password: ")?;
    let unlocked = vault::open(vault_path, &master_password)?;

    let matches: Vec<&Entry> = unlocked
        .data
        .entries
        .iter()
        .filter(|entry| {
            entry.service == service
                && username_filter.is_none_or(|username| entry.username == username)
        })
        .collect();

    if matches.is_empty() {
        bail!("no matching entry found")
    }

    if matches.len() > 1 && username_filter.is_none() {
        println!("Found multiple entries for service '{service}':");
        for entry in matches {
            println!("- {}", entry.username);
        }
        println!("Use --username to select one entry.");
        return Ok(());
    }

    let entry = matches[0];
    println!("Service : {}", entry.service);
    println!("Username: {}", entry.username);
    if args.show_password {
        println!("Password: {}", entry.password);
    } else {
        println!("Password: ********");
    }
    if let Some(notes) = &entry.notes {
        println!("Notes   : {notes}");
    }
    println!("Updated : {}", entry.updated_at);
    Ok(())
}

fn list_entries(vault_path: &Path) -> Result<()> {
    let master_password = prompt_secret("Master password: ")?;
    let mut unlocked = vault::open(vault_path, &master_password)?;

    if unlocked.data.entries.is_empty() {
        println!("Vault is empty.");
        return Ok(());
    }

    unlocked.data.sort_entries();
    for entry in &unlocked.data.entries {
        println!("{} / {}", entry.service, entry.username);
    }
    println!("Total entries: {}", unlocked.data.entries.len());
    Ok(())
}

fn delete_entry(vault_path: &Path, args: DeleteArgs) -> Result<()> {
    let service = args.service.trim();
    if service.is_empty() {
        bail!("service is required")
    }
    let username = args
        .username
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let master_password = prompt_secret("Master password: ")?;
    let mut unlocked = vault::open(vault_path, &master_password)?;

    let removed = unlocked.data.delete_entries(service, username);
    if removed == 0 {
        bail!("no matching entry to delete")
    }

    vault::save_with_key(vault_path, &unlocked.key, &unlocked.salt, &unlocked.data)?;
    println!(
        "Deleted {removed} entr{}",
        if removed == 1 { "y" } else { "ies" }
    );
    Ok(())
}

fn prompt_secret(prompt: &str) -> Result<Zeroizing<String>> {
    prompt_password(prompt)
        .map(Zeroizing::new)
        .with_context(|| format!("failed to read input for prompt: {prompt}"))
}
