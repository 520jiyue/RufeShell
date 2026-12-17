use crate::domain::AppError;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyKind {
    Http,
    Socks5,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyConfig {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub username: String,
}

fn checked_host(host: &str) -> Result<&str, AppError> {
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if bare.is_empty()
        || bare.len() > 255
        || (bare.parse::<IpAddr>().is_err()
            && !bare
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c)))
    {
        return Err(AppError::Validation("代理或目标地址无效".into()));
    }
    Ok(bare)
}

impl ProxyConfig {
    pub fn validate(&self) -> Result<(), AppError> {
        checked_host(&self.host)?;
        if self.port == 0
            || self.username.len() > 255
            || self.username.contains(['\r', '\n'])
            || (self.kind == ProxyKind::Http && self.username.contains(':'))
        {
            return Err(AppError::Validation("代理端口或用户名无效".into()));
        }
        Ok(())
    }

    pub async fn connect(
        &self,
        host: &str,
        port: u16,
        password: Option<&str>,
    ) -> Result<TcpStream, AppError> {
        self.validate()?;
        let host = checked_host(host)?;
        let mut stream = TcpStream::connect((checked_host(&self.host)?, self.port))
            .await
            .map_err(|err| AppError::Ssh(format!("代理连接失败：{err}")))?;
        stream.set_nodelay(true)?;
        match self.kind {
            ProxyKind::Http => self.http(&mut stream, host, port, password).await?,
            ProxyKind::Socks5 => self.socks5(&mut stream, host, port, password).await?,
        }
        Ok(stream)
    }

    async fn http(
        &self,
        stream: &mut TcpStream,
        host: &str,
        port: u16,
        password: Option<&str>,
    ) -> Result<(), AppError> {
        let authority = if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
        if !self.username.is_empty() {
            let token = STANDARD.encode(format!(
                "{}:{}",
                self.username,
                password.unwrap_or_default()
            ));
            request.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
        }
        request.push_str("\r\n");
        stream.write_all(request.as_bytes()).await?;
        // Never consume SSH identification bytes coalesced with the last header.
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            if headers.len() >= 16384 {
                return Err(AppError::Ssh("HTTP CONNECT 响应头过长".into()));
            }
            headers.push(stream.read_u8().await?);
        }
        let first = headers.split(|b| *b == b'\r').next().unwrap_or_default();
        let mut status = std::str::from_utf8(first)
            .unwrap_or_default()
            .split_ascii_whitespace();
        if !matches!(status.next(), Some("HTTP/1.0" | "HTTP/1.1")) {
            return Err(AppError::Ssh("HTTP CONNECT 响应格式无效".into()));
        }
        match status.next().and_then(|s| s.parse::<u16>().ok()) {
            Some(200..=299) => Ok(()),
            Some(407) => Err(AppError::Credential(
                "HTTP 407：代理需要认证或凭据无效".into(),
            )),
            Some(code) => Err(AppError::Ssh(format!("HTTP CONNECT 被拒绝 ({code})"))),
            None => Err(AppError::Ssh("HTTP CONNECT 状态码无效".into())),
        }
    }

    async fn socks5(
        &self,
        stream: &mut TcpStream,
        host: &str,
        port: u16,
        password: Option<&str>,
    ) -> Result<(), AppError> {
        let method = if self.username.is_empty() { 0 } else { 2 };
        stream.write_all(&[5, 1, method]).await?;
        let mut reply = [0; 2];
        stream.read_exact(&mut reply).await?;
        if reply != [5, method] {
            return Err(AppError::Credential("SOCKS5 代理拒绝了认证方式".into()));
        }
        if method == 2 {
            let password = password.unwrap_or_default().as_bytes();
            if password.is_empty() || password.len() > 255 {
                return Err(AppError::Validation(
                    "SOCKS5 代理密码应为 1–255 字节".into(),
                ));
            }
            let mut auth = vec![1, self.username.len() as u8];
            auth.extend_from_slice(self.username.as_bytes());
            auth.push(password.len() as u8);
            auth.extend_from_slice(password);
            stream.write_all(&auth).await?;
            stream.read_exact(&mut reply).await?;
            if reply != [1, 0] {
                return Err(AppError::Credential("SOCKS5 代理认证失败".into()));
            }
        }
        let mut request = vec![5, 1, 0];
        match host.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) => {
                request.push(1);
                request.extend(ip.octets());
            }
            Ok(IpAddr::V6(ip)) => {
                request.push(4);
                request.extend(ip.octets());
            }
            Err(_) => {
                request.extend([3, host.len() as u8]);
                request.extend_from_slice(host.as_bytes());
            }
        }
        request.extend(port.to_be_bytes());
        stream.write_all(&request).await?;
        let mut header = [0; 4];
        stream.read_exact(&mut header).await?;
        if header[..3] != [5, 0, 0] {
            return Err(AppError::Ssh(format!(
                "SOCKS5 CONNECT 失败 ({})",
                header[1]
            )));
        }
        let len = match header[3] {
            1 => 4,
            4 => 16,
            3 => stream.read_u8().await? as usize,
            _ => return Err(AppError::Ssh("SOCKS5 地址类型无效".into())),
        };
        stream.read_exact(&mut vec![0; len + 2]).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn listener(kind: ProxyKind) -> (ProxyConfig, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = ProxyConfig {
            kind,
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            username: "test".into(),
        };
        (config, listener)
    }

    #[tokio::test]
    async fn http_preserves_banner_and_handles_rejection() {
        for code in [200, 407, 403] {
            let (cfg, listener) = listener(ProxyKind::Http).await;
            let server = tokio::spawn(async move {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut req = Vec::new();
                while !req.ends_with(b"\r\n\r\n") {
                    req.push(s.read_u8().await.unwrap());
                }
                let req = String::from_utf8(req).unwrap();
                assert!(req.starts_with("CONNECT [::1]:22 HTTP/1.1\r\n"));
                assert!(req.contains("Proxy-Authorization: Basic dGVzdDp4"));
                s.write_all(format!("HTTP/1.1 {code} status\r\n\r\nSSH-2.0-test\r\n").as_bytes())
                    .await
                    .unwrap();
            });
            let result = cfg.connect("::1", 22, Some("x")).await;
            if code == 200 {
                let mut banner = String::new();
                result.unwrap().read_to_string(&mut banner).await.unwrap();
                assert_eq!(banner, "SSH-2.0-test\r\n");
            } else {
                assert!(result.is_err());
            }
            server.await.unwrap();
        }
        assert!(checked_host("test\r\nX: abc").is_err());
    }

    #[tokio::test]
    async fn socks_auth_and_remote_dns() {
        let (cfg, listener) = listener(ProxyKind::Socks5).await;
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            for (expected, response) in [
                (&[5, 1, 2][..], &[5, 2][..]),
                (b"\x01\x04test\x01x", &[1, 0]),
                (
                    b"\x05\x01\x00\x03\x08internal\x00\x16",
                    b"\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x16S",
                ),
            ] {
                let mut received = vec![0; expected.len()];
                s.read_exact(&mut received).await.unwrap();
                assert_eq!(received, expected);
                s.write_all(response).await.unwrap();
            }
        });
        let mut tunnel = cfg.connect("internal", 22, Some("x")).await.unwrap();
        assert_eq!(tunnel.read_u8().await.unwrap(), b'S');
        server.await.unwrap();
    }

    #[tokio::test]
    async fn socks5_connects_to_ipv6_targets_without_authentication() {
        let (mut config, listener) = listener(ProxyKind::Socks5).await;
        config.username.clear();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut greeting = [0; 3];
            stream.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [5, 1, 0]);
            stream.write_all(&[5, 0]).await.unwrap();

            let mut request = [0; 22];
            stream.read_exact(&mut request).await.unwrap();
            let mut expected = vec![5, 1, 0, 4];
            expected.extend(std::net::Ipv6Addr::LOCALHOST.octets());
            expected.extend(22u16.to_be_bytes());
            assert_eq!(request.to_vec(), expected);
            stream
                .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 22])
                .await
                .unwrap();
        });

        let tunnel = config.connect("::1", 22, None).await.unwrap();
        drop(tunnel);
        server.await.unwrap();
    }
}
