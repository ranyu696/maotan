use grammers_client::{Client, SignInError};
use grammers_mtsender::SenderPool;
use grammers_session::storages::MemorySession;
use grammers_session::types::{DcOption, PeerId, PeerInfo, UpdatesState};
use grammers_session::Session;
use serde::Serialize;
use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::Arc;

#[derive(Serialize)]
struct ExportedSessionJson {
    home_dc: i32,
    dc_options: HashMap<i32, DcOption>,
    peer_infos: HashMap<PeerId, PeerInfo>,
    updates_state: UpdatesState,
}

fn prompt(label: &str) -> anyhow::Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut buf = String::new();
    io::stdin().read_line(&mut buf)?;
    Ok(buf.trim().to_string())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    println!("=== 猫探 (MaoTan) MTProto 协议小号登录生成器 ===");
    let api_id: i32 = std::env::var("TG_API_ID")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&v| v > 0)
        .unwrap_or_else(|| prompt("请输入 TG_API_ID (来自 my.telegram.org): ").unwrap().parse().unwrap());

    let api_hash = std::env::var("TG_API_HASH")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| prompt("请输入 TG_API_HASH: ").unwrap());

    let phone = prompt("请输入小号国际格式手机号 (如 +447xxxxxxxxx): ")?;

    let mem_session = Arc::new(MemorySession::default());
    let pool = SenderPool::new(mem_session.clone(), api_id);
    let client = Client::new(pool.handle);
    tokio::spawn(pool.runner.run());

    let token = client.request_login_code(&phone, &api_hash).await?;
    let code = prompt("请输入收到的 Telegram 验证码: ")?;

    match client.sign_in(&token, &code).await {
        Ok(user) => {
            println!("✅ 登录成功: {}", user.full_name());
        }
        Err(SignInError::PasswordRequired(pw_token)) => {
            let password = prompt("该账号开启了两步验证 (2FA)，请输入二级密码: ")?;
            let user = client.check_password(pw_token, password.as_bytes()).await?;
            println!("✅ 二级密码验证通过: {}", user.full_name());
        }
        Err(e) => anyhow::bail!("登录失败: {e}"),
    }

    let home_dc = mem_session.home_dc_id()?;
    let mut dc_options = HashMap::new();
    for dc_id in 1..=5 {
        if let Some(opt) = mem_session.dc_option(dc_id)? {
            dc_options.insert(dc_id, opt);
        }
    }
    let updates_state = mem_session.updates_state().await?;

    let exported = ExportedSessionJson {
        home_dc,
        dc_options,
        peer_infos: HashMap::new(),
        updates_state,
    };

    std::fs::create_dir_all("./data/sessions")?;
    let safe_name: String = phone.chars().filter(|c| c.is_ascii_digit()).collect();
    let out_path = format!("./data/sessions/acc_{safe_name}.json");
    std::fs::write(&out_path, serde_json::to_string_pretty(&exported)?)?;
    println!("🎉 会话凭证已导出至 {out_path}，重启服务即可自动加入爬虫账号池！");
    Ok(())
}
