//! Windows I/O and presentation for the portable paired connection policy.
use super::*;
use session::{Device, Probe, Route, Status};

pub(super) struct Saved {
    pub host: PairedHost,
    pub identity: ClientIdentity,
    pub cert: Vec<u8>,
    pub player: PathBuf,
}

pub(super) fn label(path: NetworkPath) -> &'static str {
    match path {
        NetworkPath::Address(Route::Lan) => LAN_ROUTE,
        NetworkPath::Address(Route::Ip) => IP_ROUTE,
        NetworkPath::Address(Route::Public) => PUBLIC_ROUTE,
        NetworkPath::Relay => "个人中继",
        NetworkPath::Ipv6 => "跨网 IPv6 直连",
        NetworkPath::DirectUdp => "跨网 UDP 直连",
        NetworkPath::Ipv4 | NetworkPath::IceDirect => "跨网 P2P 直连",
        NetworkPath::Unknown => "跨网连接",
    }
}

pub(super) fn clear_link(session: &mut ClientSessionInfo) {
    session.route = None;
    session.actual_path = None;
    session.transport = None;
}

pub(super) fn report(session: &mut ClientSessionInfo, link: Link) {
    session.route = Some(label(link.path).into());
    session.actual_path = Some(link.path.name().into());
    session.transport = Some(link.carrier.name().into());
}

impl From<GameStreamError> for Failure {
    fn from(error: GameStreamError) -> Self {
        match error {
            GameStreamError::Cancelled => Self::Cancelled,
            GameStreamError::CertMismatch(_) => Self::Identity,
            GameStreamError::AuthRejected(..) => Self::Revoked,
            GameStreamError::Unreachable(reason) => Self::Transport(reason),
            other => Self::Protocol(other.to_string()),
        }
    }
}

impl PairedHost {
    pub(super) fn verified_certificate(&self) -> Result<Vec<u8>, Failure> {
        let cert = parse_cert_pem(self.cert_pem.as_bytes()).map_err(|_| Failure::Identity)?;
        pairing::verify_certificate(&self.id, &cert)?;
        Ok(cert)
    }
}

impl session::Platform for SessionContext {
    type Device = Saved;
    type Peer = gamestream::ServerInfo;

    fn load(&self, id: &str) -> Result<Option<Device<Saved>>, Failure> {
        self.update_session(|s| {
            s.host_id = Some(id.to_owned());
            clear_link(s);
            s.stage = "正在读取配对记录…".into();
        });
        let Some(host) = PairedHostStore::new(&self.client_dir)
            .find(id)
            .map_err(|e| Failure::Setup(format!("无法读取配对记录：{e}")))?
        else {
            return Ok(None);
        };
        self.update_session(|s| {
            s.host_name = Some(host.name.clone());
            s.stage = "正在验证本机客户端身份…".into();
        });
        let cert = host.verified_certificate()?;
        let identity = self.load_identity().map_err(Failure::Setup)?;
        self.request.check()?;
        let player = self.resolve_player().map_err(Failure::Setup)?;
        Ok(Some(Device {
            uuid: host.uuid.clone(),
            local: lan_address(Some(&host.address)),
            port: host.port,
            remote: host.remote_address.clone(),
            previous: match host.last_route.as_deref() {
                Some(LAN_ROUTE) => Some(Route::Lan),
                Some(IP_ROUTE) => Some(Route::Ip),
                Some(PUBLIC_ROUTE) => Some(Route::Public),
                _ => None,
            },
            handle: Saved {
                host,
                identity,
                cert,
                player,
            },
        }))
    }

    fn recovering(&self) {
        self.update_session(|s| {
            s.phase = ClientSessionPhase::Connecting;
            clear_link(s);
            s.stage = "网络中断，正在恢复连接…".into();
        });
    }

    fn discover(&self, id: &str) -> Option<(String, u16)> {
        self.update_session(|s| s.stage = "正在检查局域网直连…".into());
        discovery::find_host(id, Duration::from_millis(900))
            .ok()
            .flatten()
            .map(|h| (h.address.to_string(), h.port))
    }

    fn on_link(&self, ip: Ipv4Addr) -> bool {
        discovery::is_on_local_link(ip)
    }

    fn probe(&self, device: &Saved, probe: &Probe) -> Result<Status<Self::Peer>, Failure> {
        let route = label(NetworkPath::Address(probe.route));
        self.update_session(|s| {
            clear_link(s);
            s.route = Some(route.into());
            s.stage = format!("正在尝试{route}（{}）…", probe.address);
        });
        let info = device
            .client(probe, &self.request)
            .server_info_https(probe.timeout)?;
        Ok(Status {
            uuid: info.unique_id.clone(),
            paired: info.paired,
            handle: info,
        })
    }

    fn stream(
        &self,
        device: &Saved,
        probe: &Probe,
        info: Self::Peer,
        player: &mut Playback<'_>,
    ) -> Result<(), Failure> {
        let mut record = device.host.clone();
        if probe.route == Route::Lan {
            record.address = probe.address.clone();
            record.port = probe.port;
            if info.external_ip.is_some() {
                record.remote_address = info.external_ip.clone();
            }
        }
        self.launch_and_stream(
            &device.client(probe, &self.request),
            &info,
            &device.player,
            &record,
            &probe.address,
            None,
            Link {
                path: NetworkPath::Address(probe.route),
                carrier: Carrier::Native,
            },
            player,
        )
    }
}

impl Saved {
    fn client<'a>(&'a self, probe: &Probe, request: &'a Request) -> GameStreamClient<'a> {
        GameStreamClient::new(
            &self.identity,
            &probe.address,
            probe.port,
            Some(self.cert.clone()),
        )
        .with_request(request)
    }
}

impl SessionContext {
    pub(super) fn verify_bridge<T>(
        &self,
        link: Link,
        verify: impl FnOnce() -> Result<T, GameStreamError>,
    ) -> Result<T, Failure> {
        self.update_session(|s| {
            report(s, link);
            s.stage = format!("已建立{}，正在验证主机身份…", label(link.path));
        });
        verify().map_err(Failure::from)
    }

    pub(super) fn session_failed(&self, error: Failure) {
        use FailureCategory::{
            AuthRevoked, ConnectionSetupFailed, PlayerFailed, StreamConnectionFailed,
        };
        let diagnostic = self.request.take_diagnostic();
        let (category, message) = match error {
            Failure::Cancelled => return,
            Failure::PairingTimeout => (
                FailureCategory::PairingFailed,
                "配对已超时，请在两端重新发起连接。".into(),
            ),
            Failure::RecoveryExpired => (
                StreamConnectionFailed,
                "未能及时恢复连接。请检查网络后重试。".into(),
            ),
            Failure::Channel(error) => {
                let detail = match diagnostic {
                    Some(previous) => format!("{previous}\n{}", error.detail),
                    None => error.detail,
                };
                return self.fail(None, None, wan_category(error.kind), error.message, Some(detail));
            }
            Failure::MissingPairing => (
                AuthRevoked,
                "本机没有这台电脑的配对记录。请重新配对。".into(),
            ),
            Failure::Identity => (
                AuthRevoked,
                "主机证书或设备身份校验失败。请核实被控电脑的身份后重新配对。".into(),
            ),
            Failure::Revoked => (
                AuthRevoked,
                "被控电脑未确认本机的授权。请检查对方的「已授权设备」，必要时重新配对。".into(),
            ),
            Failure::DesktopMissing => (
                StreamConnectionFailed,
                "被控电脑未提供可用的桌面。请检查被控端的串流服务。".into(),
            ),
            Failure::Busy => (
                StreamConnectionFailed,
                "被控电脑正在串流其他应用，请先结束当前串流。".into(),
            ),
            Failure::Setup(reason) => (ConnectionSetupFailed, reason),
            Failure::Player(reason) => (PlayerFailed, reason),
            Failure::Transport(reason)
            | Failure::Interrupted(reason)
            | Failure::Protocol(reason) => (StreamConnectionFailed, reason),
        };
        self.fail(None, None, category, message, diagnostic);
    }
}

impl Transport for SessionContext {
    type Handle = wan_client::PairedTunnel;

    fn open(&self, device: &Saved, options: Open) -> Result<Channel<Self::Handle>, Failure> {
        self.update_session(|s| {
            clear_link(s);
            s.stage = if options.relay_only {
                "正在通过个人中继连接…".into()
            } else {
                "正在通过信令服务器查找被控电脑…".into()
            };
        });
        let mut turn = self.turn_config().filter(|t| t.enabled);
        if options.relay_only {
            let config = turn.as_mut().ok_or_else(|| {
                Failure::Setup("个人中继设置已改变，请重新连接。".into())
            })?;
            config.relay_only = true;
        }
        let mut channel = wan_client::open_paired_session(
            wan_client::PairedRequest {
                state_dir: &self.client_dir,
                signal_config_dir: &self.host_dir,
                identity: &device.identity,
                host_id: &device.host.id,
                host_cert_der: &device.cert,
                turn: turn.as_ref(),
                compatibility: self.stream_settings().compatibility_mode,
                wait_for_registration: options.wait_for_registration,
                cancel: &self.request,
                progress: &|stage| self.update_session(|s| s.stage = stage.into()),
            },
            || self.resolve_bridge(),
        )?;
        if let Some((since, previous)) = self.interrupted.get() {
            let reason = match previous.path {
                NetworkPath::Relay => "relay_reconnect",
                _ => "direct_lost",
            };
            channel.handle.selection.push_str(&format!(
                " recovery_reason={reason} recovery_tunnel_ms={}", since.elapsed().as_millis()
            ));
        }
        self.update_session(|s| s.diagnostic = Some(channel.handle.selection.clone()));
        Ok(channel)
    }

    fn diagnostic(&self, channel: &Channel<Self::Handle>) -> String {
        channel.handle.diagnostic_summary()
    }

    fn status(&self, device: &Saved, channel: &Channel<Self::Handle>) -> Result<Status<Self::Peer>, Failure> {
        let verified = self.verify_bridge(channel.link, || {
            device
                .tunneled(&channel.handle, &self.request)
                .server_info_https(Duration::from_secs(8))
        });
        let info = channel.handle.check_result(verified)?;
        Ok(Status {
            uuid: info.unique_id.clone(),
            paired: info.paired,
            handle: info,
        })
    }

    fn play(
        &self,
        device: &Saved,
        channel: &Channel<Self::Handle>,
        info: Self::Peer,
        player: &mut Playback<'_>,
    ) -> Result<(), Failure> {
        let result = self.launch_and_stream(
            &device.tunneled(&channel.handle, &self.request),
            &info,
            &device.player,
            &device.host,
            "127.0.0.1",
            Some(&channel.handle),
            channel.link,
            player,
        );
        channel.handle.check_result(result)
    }
}

impl Saved {
    fn tunneled<'a>(&'a self, bridge: &wan_client::PairedTunnel, request: &'a Request) -> GameStreamClient<'a> {
        GameStreamClient::new(
            &self.identity,
            "127.0.0.1",
            bridge.local_base,
            Some(self.cert.clone()),
        )
        .with_request(request)
    }
}
