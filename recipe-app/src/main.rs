use recipe_app::{
    app_with_public_base_url, book_archive, book_snapshot, config::Settings, cover::Generator,
    database, logs, storage::FileImageStorage,
};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::net::TcpListener;
use tracing_subscriber::util::SubscriberInitExt;

type Error = Box<dyn std::error::Error + Send + Sync>;

/// Everything else starts the server.
const COMMANDS: [&str; 6] = [
    "clear-pdf-cache",
    "import",
    "export",
    "healthcheck",
    "token",
    "rebuild-derived",
];

#[tokio::main]
async fn main() -> Result<(), Error> {
    let settings = Settings::load()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let secrets = settings.openrouter_api_key.iter().cloned().collect();
    // Only the server writes log files: commands such as the health check run
    // beside it and would rotate the files under it.
    let serving = !args
        .first()
        .is_some_and(|command| COMMANDS.contains(&command.as_str()));
    let (log_file, log_error) = if serving {
        match logs::LogFile::open(&settings.log_dir(), logs::MAX_FILE_BYTES, logs::MAX_FILES) {
            Ok(file) => (Some(Arc::new(file)), None),
            Err(error) => (None, Some(error)),
        }
    } else {
        (None, None)
    };
    logs::subscriber(log_file.clone(), secrets).init();
    if let Some(error) = log_error {
        tracing::error!(directory = %settings.log_dir().display(), %error, "log files are unavailable; logging to stdout only");
    }
    if serving {
        log_startup(&settings);
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        tracing::error!(%panic, "the app panicked");
        default_hook(panic);
    }));
    let result = run(settings, args, log_file).await;
    if let Err(error) = &result {
        tracing::error!(%error, "stopped by an error");
    }
    result
}

/// What the server is configured to do, without secrets.
fn log_startup(settings: &Settings) {
    let config = std::env::var("APP_CONFIG_FILE").unwrap_or_else(|_| "config.toml".into());
    tracing::info!(
        version = recipe_app::VERSION,
        config_file_found = std::path::Path::new(&config).exists(),
        config_file = config,
        database = %settings.database_path.display(),
        content_dir = %settings.content_dir.display(),
        log_dir = %settings.log_dir().display(),
        public_base_url = settings.public_base_url,
        mcp_allowed_origins = ?settings.mcp_allowed_origins,
        cover_generation = settings.openrouter_api_key.as_deref().is_some_and(|key| !key.trim().is_empty()),
        cover_model = settings.cover_model,
        "recipe app starting"
    );
}

async fn run(
    settings: Settings,
    args: Vec<String>,
    log_file: Option<Arc<logs::LogFile>>,
) -> Result<(), Error> {
    if args.first().map(String::as_str) == Some("clear-pdf-cache") {
        if args.len() != 1 {
            return Err("usage: recipe-app clear-pdf-cache".into());
        }
        let cache = settings.content_dir.join(".cache").join("recipe-pdf");
        book_archive::safe_path(&cache)?;
        match std::fs::remove_dir_all(&cache) {
            Ok(()) => println!("PDF cache cleared."),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                println!("PDF cache is already empty.")
            }
            Err(error) => return Err(error.into()),
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("import") {
        if args.len() != 3 || args[1] != "--src" {
            return Err("usage: recipe-app import --src PATH".into());
        }
        book_archive::import_tree(
            std::path::Path::new(&args[2]),
            &settings.database_path,
            &settings.content_dir,
        )
        .await?;
        println!("Book imported.");
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("export") {
        if args.len() != 3 || args[1] != "--dest" {
            return Err("usage: recipe-app export --dest PATH".into());
        }
        let dest = std::path::Path::new(&args[2]);
        book_archive::safe_path(dest)?;
        book_archive::safe_path(&settings.database_path)?;
        book_archive::safe_path(&settings.content_dir)?;
        let absolute = if dest.exists() {
            dest.canonicalize()?
        } else {
            let parent = dest
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new("."));
            parent
                .canonicalize()?
                .join(dest.file_name().ok_or("invalid destination")?)
        };
        let database = settings.database_path.canonicalize()?;
        let content = settings.content_dir.canonicalize()?;
        if database.starts_with(&absolute)
            || content.starts_with(&absolute)
            || absolute.starts_with(&content)
        {
            return Err("export destination overlaps application data".into());
        }
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&database)
            .read_only(true)
            .busy_timeout(Duration::from_secs(5));
        tracing::info!("book export started");
        let started = std::time::Instant::now();
        let pool = sqlx::SqlitePool::connect_with(options).await?;
        let snapshot = book_snapshot::capture(
            &pool,
            std::sync::Arc::new(book_archive::ExportImages(content)),
        )
        .await?;
        book_archive::write_tree(dest, snapshot)?;
        tracing::info!(
            duration_ms = started.elapsed().as_millis() as u64,
            "book export finished"
        );
        println!("Book exported.");
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("healthcheck") {
        let mut address: SocketAddr = settings.bind_addr.parse()?;
        if address.ip().is_unspecified() {
            address.set_ip(match address.ip() {
                IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
                IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
            });
        }
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()?
            .get(format!("http://{address}/health"))
            .send()
            .await?
            .error_for_status()?;
        return Ok(());
    }
    tokio::fs::create_dir_all(&settings.content_dir).await?;
    let pool = database::connect(&settings.database_path).await?;
    database::migrate(&pool).await?;
    if args.first().map(String::as_str) == Some("token") {
        match args.as_slice() {
            [_, command] if command == "list" => {
                println!("ID\tLABEL\tCREATED\tLAST USED\tSTATUS");
                for token in recipe_app::token::list(&pool).await? {
                    println!(
                        "{}\t{}\t{}\t{}\t{}",
                        token.id,
                        token.label,
                        token.created_at,
                        token.last_used_at.as_deref().unwrap_or("-"),
                        if token.revoked { "revoked" } else { "active" }
                    );
                }
            }
            [_, command, flag, label] if flag == "--label" => match command.as_str() {
                "create" => println!("{}", recipe_app::token::create(&pool, label).await?),
                "rotate" => println!("{}", recipe_app::token::rotate(&pool, label).await?),
                "revoke" => recipe_app::token::revoke(&pool, label).await?,
                _ => return Err("invalid token command".into()),
            },
            [_, command, flag, id] if flag == "--id" => match command.as_str() {
                "rotate" => println!("{}", recipe_app::token::rotate_id(&pool, id).await?),
                "revoke" => recipe_app::token::revoke_id(&pool, id).await?,
                _ => return Err("invalid token command".into()),
            },
            _ => return Err("usage: token list | token create --label LABEL | token rotate|revoke --label LABEL | --id ID".into()),
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("rebuild-derived") {
        recipe_app::rebuild_derived(&pool).await?;
        println!("Derived ingredient links rebuilt.");
        return Ok(());
    }
    recipe_app::ensure_derived(&pool).await?;
    let cover_generator = match settings.openrouter_api_key {
        Some(key) if !key.trim().is_empty() => {
            let prompt = settings
                .cover_prompt_file
                .as_ref()
                .map(std::fs::read_to_string)
                .transpose()?;
            Some(Arc::new(Generator::new(
                key,
                Some(settings.cover_model),
                prompt,
            )?))
        }
        _ => None,
    };

    let address: SocketAddr = settings.bind_addr.parse()?;
    let listener = TcpListener::bind(address).await?;
    tracing::info!(
        address = %listener.local_addr()?,
        "recipe app listening"
    );
    axum::serve(
        listener,
        app_with_public_base_url(
            pool,
            Arc::new(FileImageStorage::new(settings.content_dir)),
            cover_generator,
            settings.mcp_allowed_origins,
            settings
                .public_base_url
                .as_deref()
                .and_then(recipe_app::config::parse_public_base_url),
            log_file,
        ),
    )
    .await?;
    Ok(())
}
