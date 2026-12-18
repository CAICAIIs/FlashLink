//! Windows I/O and presentation for the portable paired connection policy.
use super::*;
use session::{Device, Probe, Route, Status};

pub(super) struct Saved {
    pub host: PairedHost,
    pub identity: ClientIdentity,
    pub cert: Vec<u8>,
    pub player: PathBuf,
}

fn label(route: Route) -> &'static str {
    match route {
        Route::Lan => LAN_ROUTE,
        Route::Ip => IP_ROUTE,
        Route::Public => PUBLIC_ROUTE,
    }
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
            s.route = None;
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
        let route = label(probe.route);
        self.update_session(|s| {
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
            0,
            label(probe.route),
            false,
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
    pub(super) fn session_failed(&self, error: Failure) {
        use FailureCategory::{
            AuthRevoked, ConnectionSetupFailed, PlayerFailed, StreamConnectionFailed,
        };
        let (category, message) = match error {
            Failure::Cancelled => return,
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
        self.fail(None, None, category, message, None);
    }
}
