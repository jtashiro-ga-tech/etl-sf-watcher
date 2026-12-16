use anyhow::{Context, Result};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use reqwest::{Client, multipart};
use std::collections::{HashMap, HashSet};
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::{Semaphore, mpsc};

struct InFlightGuard {
    set: Arc<Mutex<HashSet<PathBuf>>>,
    path: PathBuf,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = self.set.lock() {
            active.remove(&self.path);
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();

    let server_url = std::env::var("SERVER_URL").context("SERVER_URL must be set in .env (e.g., https://etl.ram-service-excellence.com/api/upload)")?;
    let secret_token = std::env::var("SECRET_TOKEN").context("SECRET_TOKEN must be set in .env to match server UPLOAD_SECRET_TOKEN")?;

    const TEST_MODE: bool = false;

    let watch_dir = if TEST_MODE {
        dirs::home_dir().context("Could not find home directory.")?.join("ETL Sync")
    } else {
        dirs::download_dir().context("Could not find Downloads directory.")?
    };

    tokio::fs::create_dir_all(&watch_dir).await.context("Could not create watch directory.")?;

    println!("👀 Watching directory: {:?}", watch_dir);
    println!("🧪 Test mode: {}", TEST_MODE);
    println!("🎯 Target Cloudflare endpoint: {}", server_url);

    let (tx, mut rx) = mpsc::channel(200);

    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
        if let Ok(event) = res {
            let _ = tx.blocking_send(event);
        }
    })?;

    watcher.watch(&watch_dir, RecursiveMode::NonRecursive)?;

    let http_client = Client::builder().user_agent("sf-watcher/0.2.0 (macOS)").connect_timeout(Duration::from_secs(15)).timeout(Duration::from_secs(120)).build()?;

    // Cap concurrent uploads so bursts of 5+ files don't overwhelm the server DB
    let upload_semaphore = Arc::new(Semaphore::new(2));
    let in_flight: Arc<Mutex<HashSet<PathBuf>>> = Arc::new(Mutex::new(HashSet::new()));
    let mut recent_uploads: HashMap<PathBuf, Instant> = HashMap::new();

    while let Some(event) = rx.recv().await {
        if !matches!(event.kind, EventKind::Create(_) | EventKind::Modify(notify::event::ModifyKind::Name(_))) {
            continue;
        }

        // Periodically prune stale entries from recent_uploads
        if recent_uploads.len() > 256 {
            recent_uploads.retain(|_, seen| seen.elapsed() < Duration::from_secs(60));
        }

        for path in event.paths {
            if !is_target_file(&path) {
                continue;
            }

            if let Some(last_seen) = recent_uploads.get(&path) {
                if last_seen.elapsed() < Duration::from_secs(10) {
                    continue;
                }
            }

            {
                let mut active = in_flight.lock().unwrap_or_else(|e| e.into_inner());
                if !active.insert(path.clone()) {
                    continue;
                }
            }

            recent_uploads.insert(path.clone(), Instant::now());

            let guard = InFlightGuard {
                set: Arc::clone(&in_flight),
                path: path.clone(),
            };

            println!("📄 Detected new file: {:?}", path.file_name().unwrap_or_default());

            let http_client = http_client.clone();
            let server_url = server_url.clone();
            let secret_token = secret_token.clone();
            let path_clone = path.clone();
            let sem_clone = Arc::clone(&upload_semaphore);

            tokio::spawn(async move {
                let _guard = guard;

                let _permit = match sem_clone.acquire().await {
                    Ok(permit) => permit,
                    Err(_) => return,
                };

                let is_xlsx = path_clone.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("xlsx"));

                // Wait for the file size to stabilize (and for .xlsx, verify ZIP EOCD is present)
                let mut last_size = 0;
                let mut stable_count = 0;
                let mut file_stable = false;

                for _ in 0..120 {
                    if let Ok(meta) = tokio::fs::metadata(&path_clone).await {
                        let current_size = meta.len();

                        if current_size > 0 && current_size == last_size {
                            stable_count += 1;

                            if stable_count >= 5 {
                                if !is_xlsx || has_zip_eocd(&path_clone).await {
                                    file_stable = true;
                                    break;
                                } else {
                                    stable_count = 0;
                                }
                            }
                        } else {
                            last_size = current_size;
                            stable_count = 0;
                        }
                    }

                    tokio::time::sleep(Duration::from_secs(1)).await;
                }

                if !file_stable {
                    eprintln!("❌ File did not stabilize within 120 seconds: {:?}", path_clone);
                    return;
                }

                if !path_clone.is_file() {
                    return;
                }

                match upload_file(&http_client, &server_url, &secret_token, &path_clone).await {
                    Ok(_) => {
                        println!("✅ Successfully uploaded {:?}", path_clone.file_name().unwrap_or_default());

                        if let Err(e) = tokio::fs::remove_file(&path_clone).await {
                            eprintln!("❌ Could not delete local file {:?}: {}", path_clone, e);
                        } else {
                            println!("🗑️ Deleted local file successfully.");
                        }
                    }
                    Err(e) => {
                        eprintln!("❌ Failed to upload {:?}: {:?}", path_clone, e);
                    }
                }
            });
        }
    }

    Ok(())
}

/// Verify an .xlsx (ZIP) file has its End of Central Directory record written at EOF
async fn has_zip_eocd(path: &Path) -> bool {
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        return false;
    };
    let Ok(meta) = file.metadata().await else {
        return false;
    };
    let len = meta.len();
    if len < 22 {
        return false;
    }

    let window = len.min(22 + 65_535);
    let start = len - window;
    if file.seek(SeekFrom::Start(start)).await.is_err() {
        return false;
    }

    let mut tail = Vec::with_capacity(window as usize);
    if file.read_to_end(&mut tail).await.is_err() {
        return false;
    }

    if tail.len() < 22 {
        return false;
    }

    for pos in (0..=tail.len() - 22).rev() {
        if tail[pos..pos + 4] == [0x50, 0x4B, 0x05, 0x06] {
            let comment_len = u16::from_le_bytes([tail[pos + 20], tail[pos + 21]]) as usize;
            if pos + 22 + comment_len == tail.len() {
                return true;
            }
        }
    }

    false
}

/// Filter for MiiTel CSVs, Salesforce Excel exports, and contract PDFs matching server tunnels.rs
fn is_target_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }

    path.file_name().and_then(|n| n.to_str()).map_or(false, |name| {
        if name.starts_with("~$") || name.starts_with('.') || name.ends_with(".crdownload") || name.ends_with(".part") || name.ends_with(".tmp") {
            return false;
        }

        let is_xlsx = name.ends_with(".xlsx")
            && (name.starts_with("Case Basic Details Database")
                || name.starts_with("Case Emails Database")
                || name.starts_with("Case History Database")
                || name.starts_with("Case Comments Database")
                || name.starts_with("Case Customer Details Database")
                || name.starts_with("Case Managing Contracts Database")
                || name.starts_with("Case Operator Details Database")
                || name.starts_with("Case Property Settlements Database")
                || name.starts_with("Case Rental Contracts Database"));

        let is_pdf = name.ends_with(".pdf") && (name.starts_with("重要事項説明書") || name.starts_with("全保連保証委託契約書") || name.starts_with("GTN保証委託契約書") || name.starts_with("賃貸借契約書"));

        let is_csv = name.ends_with(".csv")
            && (name.starts_with("call_flow_")
                || name.starts_with("CX Resident_Owner_ ビジネスルールブック - ビジネスルール")
                || name.starts_with("CX_KPIリードタイム遵守用 - 賃料増額フォーム_割振り用")
                || name.starts_with("賃料のご相談に関する免責事項について - 抽出用")
                || name.starts_with("予実計測 - Data Summary - 管理戸数")
                || name.starts_with("予実計測 - Data Summary - 祝日")
                || name.starts_with("予実計測 - Data Summary - 連休")
                || name.starts_with("定期出力NPI_Reportingチーム_日別件数 - 01_定期出力"));

        is_xlsx || is_pdf || is_csv
    })
}

/// Securely POST the file to the Cloudflare Tunnel endpoint using multipart/form-data
async fn upload_file(client: &Client, server_url: &str, secret_token: &str, path: &Path) -> Result<()> {
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("unknown_file").to_string();

    let mime_type = if file_name.ends_with(".pdf") {
        "application/pdf"
    } else if file_name.ends_with(".xlsx") {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
    } else if file_name.ends_with(".csv") {
        "text/csv; charset=utf-8"
    } else {
        "application/octet-stream"
    };

    let file_bytes = tokio::fs::read(path).await.context("Failed to read file")?;

    let file_part = multipart::Part::bytes(file_bytes).file_name(file_name).mime_str(mime_type)?;

    let form = multipart::Form::new().part("file", file_part);

    println!("🚀 Uploading {}...", path.display());

    let device_user = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_else(|_| "Unknown User".to_string());

    let response = client
        .post(server_url)
        .header("Authorization", format!("Bearer {}", secret_token))
        .header("x-device-user", device_user)
        .multipart(form)
        .send()
        .await?;

    let status = response.status();
    let response_text = response.text().await.unwrap_or_default();

    if status.is_success() {
        println!("📥 Server response: {}", response_text);
        Ok(())
    } else {
        Err(anyhow::anyhow!("Server returned {}: {}", status, response_text))
    }
}
