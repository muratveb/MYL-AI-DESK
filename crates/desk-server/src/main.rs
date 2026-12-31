use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use desk_server::api::{AppState, build_router};
use desk_server::sqlite_store::SqliteStore;
use desk_server::store::Store;
use desk_server::supabase_store::SupabaseStore;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .try_init();

    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8787);
    let bind_host = std::env::var("BIND_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let addr: SocketAddr = format!("{bind_host}:{port}")
        .parse()
        .expect("Invalid BIND_HOST:PORT");

    let admin_password = match std::env::var("ADMIN_PASSWORD") {
        Ok(p) if !p.trim().is_empty() => p,
        _ => {
            warn!("ADMIN_PASSWORD ortam değişkeni ayarlanmadı — yerel geliştirme şifresi kullanılıyor: myladmin2026");
            "myladmin2026".to_string()
        }
    };

    let admin_dist = std::env::var("ADMIN_DIST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("admin-web/dist"));

    let supabase_url = std::env::var("SUPABASE_URL").ok().filter(|s| !s.trim().is_empty());
    let supabase_key = std::env::var("SUPABASE_SERVICE_ROLE_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty());

    let store: Arc<dyn Store> = if let (Some(url), Some(key)) = (supabase_url, supabase_key) {
        info!("Veritabanı modu: Supabase PostgreSQL ({url})");
        Arc::new(SupabaseStore::new(url, key))
    } else {
        let db_path = std::env::var("SQLITE_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("data/mylaidesk.db"));
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        info!("Veritabanı modu: Yerel SQLite ({})", db_path.display());
        Arc::new(SqliteStore::open(&db_path).expect("SQLite veritabanı açılamadı"))
    };

    let state = Arc::new(AppState::new(store, admin_password));
    let app = build_router(state, admin_dist);

    info!("MYL AI DESK Sunucu & Admin Paneli hazır: http://{addr}");
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("Sunucu portu dinlenemedi");
    axum::serve(listener, app).await.expect("Sunucu hatası");
}
