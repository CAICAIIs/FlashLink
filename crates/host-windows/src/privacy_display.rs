use super::lan::VirtualSize;
use super::privacy_display_plan::{
    candidate_sort_key, canonical_source_groups, classify_device_bus, classify_monitor_path_tag,
    combine_mttvdd_identity, dpi_scale_percent, format_available_target_log, format_call_log,
    format_display_error, format_indexed_path_log, format_vdd_diagnostic_path_log,
    is_mtt1337_monitor_path, is_mttvdd_hardware_id, normalize_origin_positions, normalize_rotation,
    normalize_scaling, refresh_rate_candidates, refresh_rate_equivalent, relative_dpi_for_percent,
    rounded_refresh_hz, select_grouped_source_paths, should_log_vdd_diagnostic_path,
    ApplyPersistence, AvailableTargetLogInfo, PathLogInfo, PlanStrategy, VddDiagnosticPathLogInfo,
    MODE_IDX_INVALID,
};
use std::{
    cmp::Reverse,
    collections::HashMap,
    fs::OpenOptions,
    io::{self, Write},
    mem::size_of,
    path::Path,
    ptr, thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Graphics::Gdi::DISPLAYCONFIG_PATH_ACTIVE;
use windows_sys::Win32::{
    Devices::{DeviceAndDriverInstallation::*, Display::*},
    Foundation::{ERROR_INSUFFICIENT_BUFFER, LUID},
};

const DISPLAY_LOG: &str = "privacy-display.log";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct Target {
    identity: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    rotation: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_group: Option<u32>,
}

type Result<T> = std::result::Result<T, String>;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn append_display_log(dir: &Path, line: &str) {
    if let Ok(mut file) = OpenOptions::new()
        .append(true)
        .create(true)
        .open(dir.join(DISPLAY_LOG))
    {
        let _ = writeln!(file, "{line}");
    }
}

fn path_log_info(path: &DISPLAYCONFIG_PATH_INFO, modes: &[DISPLAYCONFIG_MODE_INFO]) -> PathLogInfo {
    let source_mode_idx = unsafe { path.sourceInfo.Anonymous.modeInfoIdx };
    let target_mode_idx = unsafe { path.targetInfo.Anonymous.modeInfoIdx };
    let source_rect = modes
        .get(source_mode_idx as usize)
        .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
        .map(|m| {
            let s = unsafe { m.Anonymous.sourceMode };
            (s.position.x, s.position.y, s.width, s.height)
        });
    PathLogInfo {
        adapter_high: path.targetInfo.adapterId.HighPart,
        adapter_low: path.targetInfo.adapterId.LowPart,
        source_id: path.sourceInfo.id,
        target_id: path.targetInfo.id,
        path_flags: path.flags,
        source_mode_idx,
        target_mode_idx,
        source_rect,
        rotation: path.targetInfo.rotation,
        scaling: path.targetInfo.scaling,
        refresh_num: path.targetInfo.refreshRate.Numerator,
        refresh_den: path.targetInfo.refreshRate.Denominator,
    }
}

fn log_topology_call(
    log_dir: &Path,
    phase: &str,
    strategy: &str,
    flags: u32,
    status: i32,
    paths: &[DISPLAYCONFIG_PATH_INFO],
    modes: &[DISPLAYCONFIG_MODE_INFO],
) {
    let secs = now_secs();
    let single = (paths.len() == 1).then(|| path_log_info(&paths[0], modes));
    append_display_log(
        log_dir,
        &format_call_log(
            secs,
            phase,
            strategy,
            flags,
            status,
            paths.len(),
            modes.len(),
            single.as_ref(),
        ),
    );
    if paths.len() > 1 {
        let path_phase = format!("{phase}_path");
        for (idx, path) in paths.iter().enumerate() {
            let info = path_log_info(path, modes);
            append_display_log(
                log_dir,
                &format_indexed_path_log(secs, &path_phase, idx, &info),
            );
        }
    }
}

struct PlanAttempt {
    topology: Topology,
    strategy: PlanStrategy,
    config_flags: u32,
}

fn read_settled_refresh_rate(
    desired: u32,
    mut sample: impl FnMut() -> Option<DISPLAYCONFIG_RATIONAL>,
) -> Option<DISPLAYCONFIG_RATIONAL> {
    // QueryDisplayConfig can briefly return the old topology after a successful mode set.
    // Allow up to 150 ms for readback before issuing another mode change.
    let mut rate = sample();
    for _ in 0..3 {
        if rate.is_some_and(|r| refresh_rate_equivalent((r.Numerator, r.Denominator), (desired, 1)))
        {
            break;
        }
        thread::sleep(Duration::from_millis(50));
        rate = sample();
    }
    rate
}

impl PlanAttempt {
    fn is_only_target(&self, now: &Topology) -> bool {
        let [path] = now.paths.as_slice() else {
            return false;
        };
        let wanted = &self.topology.paths[0].targetInfo;
        let actual = &path.targetInfo;
        actual.adapterId.HighPart == wanted.adapterId.HighPart
            && actual.adapterId.LowPart == wanted.adapterId.LowPart
            && actual.id == wanted.id
    }

    fn observed_rate(&self, now: &Topology) -> Option<DISPLAYCONFIG_RATIONAL> {
        if !self.is_only_target(now)
            || now.primary_resolution()? != self.topology.primary_resolution()?
            || now.paths[0].targetInfo.rotation != self.topology.paths[0].targetInfo.rotation
        {
            return None;
        }
        Some(now.paths[0].targetInfo.refreshRate)
    }

    fn validate(&self, log_dir: &Path) -> std::result::Result<(), i32> {
        self.topology.apply_config(
            Some(log_dir),
            "validate",
            self.strategy.as_str(),
            self.config_flags | SDC_VALIDATE,
        )
    }

    fn apply(&self, log_dir: &Path, persistence: ApplyPersistence) -> std::result::Result<(), i32> {
        let save = match persistence {
            ApplyPersistence::SaveToDatabase => SDC_SAVE_TO_DATABASE,
            ApplyPersistence::Transient => 0,
        };
        self.topology.apply_config(
            Some(log_dir),
            "apply",
            self.strategy.as_str(),
            self.config_flags | SDC_APPLY | save,
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DisplayCheck {
    Initial,
    Monitoring,
}

#[derive(Clone, Copy)]
pub struct PrivacyDesktop {
    path: DISPLAYCONFIG_PATH_INFO,
    source: DISPLAYCONFIG_SOURCE_MODE,
    dpi_percent: Option<u32>,
    temporary: bool,
}

impl PrivacyDesktop {
    fn refresh_hz(&self) -> Option<u32> {
        let rate = self.path.targetInfo.refreshRate;
        rounded_refresh_hz(rate.Numerator, rate.Denominator)
    }
}

pub struct VirtualPlan {
    active: PlanAttempt,
    fallbacks: Vec<PlanAttempt>,
    /// Keep the requested desktop separate from the active attempt. A fallback
    /// can leave its rate unspecified and Windows may default to 60 Hz.
    desktop: PrivacyDesktop,
}

impl VirtualPlan {
    /// Last accepted private desktop size, including local changes observed by the guard.
    pub(crate) fn desktop_pixels(&self) -> (u32, u32) {
        (self.desktop.source.width, self.desktop.source.height)
    }

    pub fn activate(&mut self, log_dir: &Path) -> Result<()> {
        // When Root\MttVDD is dynamically enabled for this privacy session, Windows CCD
        // may already load the previously saved virtual-only Set-A database topology.
        // Skip a redundant SetDisplayConfig call when the active topology already matches
        // the validated plan (target, resolution, rotation, and requested refresh rate).
        if let Some(now) = Topology::active()
            .ok()
            .filter(|now| self.matches_exact(now))
        {
            log_topology_call(
                log_dir,
                "apply",
                "already_active",
                0,
                0,
                &now.paths,
                &now.modes,
            );
            self.sync_dpi(log_dir);
            return Ok(());
        }
        // Persist the virtual-only topology for the initial connected monitor set (Set A)
        // while privacy is active. When a disabled external HDMI/DP monitor enters standby,
        // drops HPD, and later re-asserts HPD, Windows reloads Set A's database entry instead
        // of re-enabling the external monitor and restarting its standby/HPD oscillation loop.
        // Restore always writes the original layout back with SDC_SAVE_TO_DATABASE.
        self.activate_with_persistence(log_dir, ApplyPersistence::SaveToDatabase)?;
        self.sync_dpi(log_dir);
        Ok(())
    }

    pub fn sync_dpi(&self, log_dir: &Path) {
        let Some(target_percent) = self.desktop.dpi_percent else {
            return;
        };
        let src = &self.active.topology.paths[0].sourceInfo;
        apply_source_dpi_percent(log_dir, src.adapterId, src.id, target_percent);
    }

    fn activate_with_persistence(
        &mut self,
        log_dir: &Path,
        persistence: ApplyPersistence,
    ) -> Result<()> {
        let desired = self.desktop.refresh_hz();
        self.apply_candidates(log_dir, |attempt, already_validated| {
            if !already_validated {
                attempt
                    .validate(log_dir)
                    .map_err(|code| format_display_error("validate", code))?;
            }
            if let Err(code) = attempt.apply(log_dir, persistence) {
                if persistence != ApplyPersistence::SaveToDatabase || code == 5 {
                    return Err(format_display_error("apply", code));
                }
                attempt
                    .apply(log_dir, ApplyPersistence::Transient)
                    .map_err(|code| format_display_error("apply", code))?;
            }
            Ok(desired.and_then(|hz| {
                read_settled_refresh_rate(hz, || {
                    Topology::active()
                        .ok()
                        .and_then(|now| attempt.observed_rate(&now))
                })
            }))
        })
    }

    fn apply_candidates(
        &mut self,
        log_dir: &Path,
        mut apply: impl FnMut(&PlanAttempt, bool) -> Result<Option<DISPLAYCONFIG_RATIONAL>>,
    ) -> Result<()> {
        let mut selected = None;
        let mut last_error = String::new();
        let desired_hz = self.desktop.refresh_hz();
        for (index, attempt) in std::iter::once(&self.active)
            .chain(&self.fallbacks)
            .enumerate()
        {
            let requested = attempt.topology.paths[0].targetInfo.refreshRate;
            let requested_hz = rounded_refresh_hz(requested.Numerator, requested.Denominator);
            // Keep an already protected desktop once the remaining attempts can only
            // ask for the display default or another rate below the requested quality.
            if selected.is_some() && requested_hz != desired_hz {
                break;
            }
            let observed = match apply(attempt, index == 0) {
                Ok(observed) => observed,
                Err(error) => {
                    last_error = error;
                    continue;
                }
            };
            selected = Some(index);
            let Some(desired) = desired_hz else {
                break;
            };
            let Some(rate) = observed.filter(|r| r.Numerator != 0 && r.Denominator != 0) else {
                // A hotplug can race the readback. The privacy guard verifies the
                // active target separately; an unreadable rate is not proof of a mismatch.
                append_display_log(
                    log_dir,
                    &format!(
                        "{} phase=refresh_readback desired_hz={desired} rr=unknown",
                        now_secs()
                    ),
                );
                break;
            };
            append_display_log(
                log_dir,
                &format!(
                    "{} phase=refresh_readback desired_hz={desired} rr={}/{}",
                    now_secs(),
                    rate.Numerator,
                    rate.Denominator
                ),
            );
            if refresh_rate_equivalent((rate.Numerator, rate.Denominator), (desired, 1)) {
                break;
            }
        }
        let index = selected.ok_or(last_error)?;
        if index > 0 {
            self.active = self.fallbacks.remove(index - 1);
        }
        self.fallbacks.clear();
        Ok(())
    }

    fn matches_exact(&self, now: &Topology) -> bool {
        let Some(rate) = self.active.observed_rate(now) else {
            return false;
        };
        // A saved lower-rate target must not bypass the initial mode selection.
        self.desktop
            .refresh_hz()
            .is_none_or(|hz| refresh_rate_equivalent((rate.Numerator, rate.Denominator), (hz, 1)))
    }

    fn current_virtual(&self) -> Option<Topology> {
        let now = Topology::active().ok()?;
        if !self.active.is_only_target(&now)
            || IdentityCache::default().available_privacy_path(&now.paths[0]) != Some(true)
        {
            return None;
        }
        now.primary_path()?;
        Some(now)
    }

    /// The guard owns the private desktop. Never enumerate replacement paths,
    /// change the driver configuration or save this request to the CCD database.
    pub fn resize(&mut self, dir: &Path, size: VirtualSize, allowed: impl Fn() -> bool) -> bool {
        let Some(before) = self.current_virtual() else {
            return false;
        };
        let path = &before.paths[0];
        if before.primary_resolution() == Some(size.pixels()) {
            return allowed();
        }
        if !source_sizes(path).contains(&size) {
            return false;
        }
        let Some(attempt) = resize_attempts(path, size)
            .into_iter()
            .find(|a| allowed() && a.validate(dir).is_ok())
        else {
            return false;
        };
        // Repeat after enumeration/validation. Windows may have changed the
        // layout independently, e.g. on hotplug or a local mode change.
        let Some(current) = self.current_virtual() else {
            return false;
        };
        if !same_source(path, &current.paths[0])
            || current.primary_resolution() != before.primary_resolution()
            || !allowed()
            || attempt.apply(dir, ApplyPersistence::Transient).is_err()
        {
            return false;
        }
        self.desktop.temporary = true;
        for i in 0..4 {
            if i != 0 {
                thread::sleep(Duration::from_millis(50));
            }
            let Some(after) = self.current_virtual() else {
                return false;
            };
            if !same_source(path, &after.paths[0]) || !allowed() {
                return false;
            }
            if after.primary_resolution() == Some(size.pixels()) {
                return self.accept_desktop(dir, &after, DisplayCheck::Monitoring);
            }
        }
        false
    }

    fn accept_desktop(&mut self, log_dir: &Path, now: &Topology, check: DisplayCheck) -> bool {
        // The adapter LUID and target ID were verified as MttVDD during planning.
        // Never learn a mode from another target or a layout with extra outputs.
        if !self.active.is_only_target(now) {
            return false;
        }
        let Some((path, source)) = now.primary_path() else {
            return false;
        };
        if (source.width, source.height) == (self.desktop.source.width, self.desktop.source.height)
        {
            return true;
        }
        if check == DisplayCheck::Initial {
            // Enabling the driver can recall a stale virtual-only CCD layout.
            return false;
        }

        // Windows Display Settings changed the private desktop. Keep the entire
        // observed mode for hotplug repair, separate from the restore snapshot.
        log_topology_call(
            log_dir,
            "private_mode_changed",
            "windows",
            0,
            0,
            &now.paths,
            &now.modes,
        );
        self.desktop.path = *path;
        self.desktop.source = source;
        self.active.topology = now.clone();
        self.active.strategy = PlanStrategy::SuppliedFullModes;
        self.fallbacks.clear();
        true
    }

    pub fn still_private(&mut self, log_dir: &Path, check: DisplayCheck) -> bool {
        let actual = Topology::active();
        if actual
            .as_ref()
            .is_ok_and(|now| self.accept_desktop(log_dir, now, check))
        {
            return true;
        }
        let secs = now_secs();
        let expected = path_log_info(&self.active.topology.paths[0], &self.active.topology.modes);
        append_display_log(
            log_dir,
            &format_indexed_path_log(secs, "verify_expected", 0, &expected),
        );
        match actual {
            Ok(now) => {
                for (idx, path) in now.paths.iter().enumerate() {
                    let info = path_log_info(path, &now.modes);
                    append_display_log(
                        log_dir,
                        &format_indexed_path_log(secs, "verify_actual", idx, &info),
                    );
                }
            }
            Err(_) => {
                append_display_log(
                    log_dir,
                    &format!("{secs} phase=verify_actual status=query_failed"),
                );
            }
        }
        log_available_targets(log_dir, secs);
        false
    }

    pub fn reapply_if_known_displays(
        &mut self,
        dir: &Path,
        known: &[Target],
        persistence: ApplyPersistence,
    ) -> Result<bool> {
        let mut now = Topology::active()?;
        // Windows may have finished the transition since the watchdog sampled
        // the mismatch. Another mode set here would restart desktop capture.
        if self.accept_desktop(dir, &now, DisplayCheck::Monitoring) {
            return Ok(false);
        }
        let mut cache = IdentityCache::default();
        now.paths.retain(|p| !cache.is_mttvdd_path(p));
        if !now.paths.is_empty() {
            let targets = now.targets()?;
            if !targets
                .iter()
                .all(|t| known.iter().any(|o| o.identity == t.identity))
            {
                return Err("显示器身份已变化".into());
            }
        }
        // When MttVDD is dynamically attached only for this privacy session, `persistence`
        // is `SaveToDatabase`: reduced privacy sets containing MttVDD (e.g. Set B_priv during
        // external monitor standby HPD drops) never occur outside privacy mode, so persisting
        // virtual-only eliminates repeated Set-B bounces without risking an unplug black screen.
        // For legacy always-on MttVDD installs, `persistence` stays `Transient`.
        // A later HPD recovery must not persist a remote temporary mode either.
        let persistence = if self.desktop.temporary {
            ApplyPersistence::Transient
        } else {
            persistence
        };
        if let Err(code) = self.active.apply(dir, persistence) {
            let fallback_ok = persistence == ApplyPersistence::SaveToDatabase
                && code != 5
                && self.active.apply(dir, ApplyPersistence::Transient).is_ok();
            if !fallback_ok {
                // Hotplug can invalidate source and target IDs. Rebuild using the
                // latest private desktop, never the immutable restore snapshot.
                let mut next = Topology::virtual_only_plan(dir, self.desktop)?;
                next.activate_with_persistence(dir, persistence)?;
                *self = next;
            }
        }
        self.sync_dpi(dir);
        Ok(true)
    }
}

fn same_source(before: &DISPLAYCONFIG_PATH_INFO, now: &DISPLAYCONFIG_PATH_INFO) -> bool {
    before.sourceInfo.id == now.sourceInfo.id
        && before.sourceInfo.adapterId.LowPart == now.sourceInfo.adapterId.LowPart
        && before.sourceInfo.adapterId.HighPart == now.sourceInfo.adapterId.HighPart
        && before.targetInfo.rotation == now.targetInfo.rotation
}

fn source_sizes(path: &DISPLAYCONFIG_PATH_INFO) -> Vec<VirtualSize> {
    use windows_sys::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW};
    let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
            adapterId: path.sourceInfo.adapterId,
            id: path.sourceInfo.id,
        },
        ..Default::default()
    };
    if unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } != 0
        || name.viewGdiDeviceName[0] == 0
        || !name.viewGdiDeviceName.contains(&0)
    {
        return Vec::new();
    }
    let mut sizes = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for i in 0..16384 {
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if unsafe { EnumDisplaySettingsW(name.viewGdiDeviceName.as_ptr(), i, &mut mode) } == 0 {
            break;
        }
        let pixels = (mode.dmPelsWidth, mode.dmPelsHeight);
        if seen.insert(pixels) {
            if let Some(size) = VirtualSize::new(pixels.0, pixels.1) {
                sizes.push(size);
            }
        }
    }
    sizes
}

fn resize_attempts(path: &DISPLAYCONFIG_PATH_INFO, size: VirtualSize) -> Vec<PlanAttempt> {
    let (width, height) = size.pixels();
    let source = DISPLAYCONFIG_SOURCE_MODE {
        width,
        height,
        ..Default::default()
    };
    let mut attempts = virtual_plan_attempts(&[*path], &[], path, source);
    attempts.retain_mut(|attempt| {
        let candidate = &mut attempt.topology.paths[0];
        candidate.targetInfo.scaling = DISPLAYCONFIG_SCALING_IDENTITY;
        same_source(path, candidate)
    });
    attempts
}

const DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE: i32 = -3;
const DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE: i32 = -4;

#[repr(C)]
struct DisplayConfigSourceDpiScaleGet {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    min_scale_rel: i32,
    cur_scale_rel: i32,
    max_scale_rel: i32,
}

#[repr(C)]
struct DisplayConfigSourceDpiScaleSet {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    scale_rel: i32,
}

fn query_source_dpi(adapter: LUID, source_id: u32) -> Option<(i32, i32, i32)> {
    let mut info = DisplayConfigSourceDpiScaleGet {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE,
            size: size_of::<DisplayConfigSourceDpiScaleGet>() as u32,
            adapterId: adapter,
            id: source_id,
        },
        min_scale_rel: 0,
        cur_scale_rel: 0,
        max_scale_rel: 0,
    };
    let status = unsafe { DisplayConfigGetDeviceInfo(&mut info.header) };
    (status == 0).then_some((info.min_scale_rel, info.cur_scale_rel, info.max_scale_rel))
}

fn source_dpi_percent(adapter: LUID, source_id: u32) -> Option<u32> {
    let (min_rel, cur_rel, _) = query_source_dpi(adapter, source_id)?;
    dpi_scale_percent(min_rel, cur_rel)
}

fn apply_source_dpi_percent(log_dir: &Path, adapter: LUID, source_id: u32, target_percent: u32) {
    let Some((min_rel, cur_rel, max_rel)) = query_source_dpi(adapter, source_id) else {
        append_display_log(
            log_dir,
            &format!(
                "{} phase=dpi_sync status=query_failed target_pct={target_percent}",
                now_secs()
            ),
        );
        return;
    };
    let cur_pct = dpi_scale_percent(min_rel, cur_rel).unwrap_or(0);
    let Some(desired_rel) = relative_dpi_for_percent(min_rel, max_rel, target_percent) else {
        return;
    };
    if desired_rel == cur_rel {
        append_display_log(
            log_dir,
            &format!(
                "{} phase=dpi_sync status=unchanged cur_pct={cur_pct} target_pct={target_percent}",
                now_secs()
            ),
        );
        return;
    }
    let mut set = DisplayConfigSourceDpiScaleSet {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE,
            size: size_of::<DisplayConfigSourceDpiScaleSet>() as u32,
            adapterId: adapter,
            id: source_id,
        },
        scale_rel: desired_rel,
    };
    let status = unsafe { DisplayConfigSetDeviceInfo(&mut set.header) };
    append_display_log(
        log_dir,
        &format!(
            "{} phase=dpi_sync status={status} cur_pct={cur_pct} target_pct={target_percent} rel={desired_rel}",
            now_secs()
        ),
    );
}

fn log_available_targets(log_dir: &Path, secs: u64) {
    let Ok(all) = Topology::query(QDC_ALL_PATHS) else {
        append_display_log(
            log_dir,
            &format!("{secs} phase=verify_available status=query_failed"),
        );
        return;
    };
    let mut entries: Vec<AvailableTargetLogInfo> = Vec::new();
    for path in &all.paths {
        let active = path.flags & DISPLAYCONFIG_PATH_ACTIVE != 0;
        let available = path.targetInfo.targetAvailable != 0;
        if !available && !active {
            continue;
        }
        let key = (
            path.targetInfo.adapterId.HighPart,
            path.targetInfo.adapterId.LowPart,
            path.targetInfo.id,
        );
        let info = AvailableTargetLogInfo {
            adapter_high: key.0,
            adapter_low: key.1,
            target_id: key.2,
            output_technology: path.targetInfo.outputTechnology,
            target_available: available,
            active,
            status_flags: path.targetInfo.statusFlags,
        };
        if let Some(existing) = entries
            .iter_mut()
            .find(|e| (e.adapter_high, e.adapter_low, e.target_id) == key)
        {
            if info.active && !existing.active {
                *existing = info;
            }
        } else {
            entries.push(info);
        }
    }
    entries.sort_by_key(|e| (e.adapter_high, e.adapter_low, e.target_id));
    for (idx, entry) in entries.iter().enumerate() {
        append_display_log(
            log_dir,
            &format_available_target_log(secs, "verify_available", idx, entry),
        );
    }
}

#[derive(Clone)]
pub struct Topology {
    paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    modes: Vec<DISPLAYCONFIG_MODE_INFO>,
}

impl Topology {
    fn query(flags: u32) -> Result<Self> {
        // Hotplug may change the required buffer sizes between the two calls.
        for _ in 0..4 {
            let (mut n, mut m) = (0, 0);
            let e = unsafe { GetDisplayConfigBufferSizes(flags, &mut n, &mut m) };
            if e != 0 {
                return Err(format!("读取显示数量失败 ({e})"));
            }
            if n == 0 || n > 8192 || m > 32768 {
                return Err("显示路径数量异常".into());
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); m as usize];
            let e = unsafe {
                QueryDisplayConfig(
                    flags,
                    &mut n,
                    paths.as_mut_ptr(),
                    &mut m,
                    modes.as_mut_ptr(),
                    ptr::null_mut(),
                )
            };
            if e == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if e != 0 {
                return Err(format!("无法查询显示配置 ({e})"));
            }
            paths.truncate(n as usize);
            modes.truncate(m as usize);
            return Ok(Self { paths, modes });
        }
        Err("显示器正在重新连接，请稍后重试".into())
    }

    pub fn active() -> Result<Self> {
        Self::query(QDC_ONLY_ACTIVE_PATHS)
    }

    /// `Some(true)` while a privacy target is available, `Some(false)` when every path is
    /// definitely not one, and `None` when a path could not be identified. An unknown state
    /// must never be read as "disabled".
    pub fn privacy_target_available() -> Result<Option<bool>> {
        let mut cache = IdentityCache::default();
        let mut unknown = false;
        for path in &Self::query(QDC_ALL_PATHS)?.paths {
            match cache.available_privacy_path(path) {
                Some(true) => return Ok(Some(true)),
                Some(false) => {}
                None => unknown = true,
            }
        }
        Ok(if unknown { None } else { Some(false) })
    }

    fn apply_config(
        &self,
        log_dir: Option<&Path>,
        phase: &str,
        strategy: &str,
        flags: u32,
    ) -> std::result::Result<(), i32> {
        let modes = if self.modes.is_empty() {
            ptr::null()
        } else {
            self.modes.as_ptr()
        };
        let paths = if self.paths.is_empty() {
            ptr::null()
        } else {
            self.paths.as_ptr()
        };
        let e = unsafe {
            SetDisplayConfig(
                self.paths.len() as _,
                paths,
                self.modes.len() as _,
                modes,
                flags,
            )
        };
        if let Some(dir) = log_dir {
            log_topology_call(dir, phase, strategy, flags, e, &self.paths, &self.modes);
        }
        if e == 0 {
            Ok(())
        } else {
            Err(e)
        }
    }

    fn source_mode(&self, path: &DISPLAYCONFIG_PATH_INFO) -> Option<DISPLAYCONFIG_SOURCE_MODE> {
        let idx = unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize;
        let mode = self.modes.get(idx)?;
        if mode.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
            return None;
        }
        let source = unsafe { mode.Anonymous.sourceMode };
        (source.width > 0 && source.height > 0).then_some(source)
    }

    fn primary_path(&self) -> Option<(&DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_MODE)> {
        self.paths.iter().find_map(|path| {
            let source = self.source_mode(path)?;
            (source.position.x == 0 && source.position.y == 0).then_some((path, source))
        })
    }

    /// CCD source dimensions are already desktop pixels, independent of DPI scaling.
    pub(crate) fn primary_resolution(&self) -> Option<(u32, u32)> {
        self.primary_path()
            .map(|(_, source)| (source.width, source.height))
    }

    pub(crate) fn virtual_sizes(&self) -> Vec<VirtualSize> {
        match self.paths.as_slice() {
            [path] if is_mttvdd_path(path) => source_sizes(path),
            _ => Vec::new(),
        }
    }

    fn physical_source(
        &self,
        mut is_virtual: impl FnMut(&DISPLAYCONFIG_PATH_INFO) -> bool,
    ) -> Option<(&DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_MODE)> {
        let primary = self.primary_path()?;
        if !is_virtual(primary.0) {
            return Some(primary);
        }
        // A pre-existing MttVDD may already own (0, 0). Use the highest-priority
        // physical path rather than inheriting the virtual display's saved size.
        self.paths
            .iter()
            .filter(|p| !is_virtual(p))
            .find_map(|p| self.source_mode(p).map(|source| (p, source)))
    }

    pub fn privacy_desktop(&self) -> Result<PrivacyDesktop> {
        let mut cache = IdentityCache::default();
        let (path, source) = self
            .physical_source(|p| cache.is_mttvdd_path(p))
            .ok_or("当前没有可保护的物理显示器。")?;
        Ok(PrivacyDesktop {
            path: *path,
            source,
            dpi_percent: source_dpi_percent(path.sourceInfo.adapterId, path.sourceInfo.id),
            temporary: false,
        })
    }

    pub fn targets(&self) -> Result<Vec<Target>> {
        let mut entries = Vec::new();
        for path in &self.paths {
            let identity = target_identity(path)
                .ok_or_else(|| "无法识别原显示器，未开启隐私。".to_string())?;
            let idx = unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize;
            let mode = self
                .modes
                .get(idx)
                .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
                .ok_or("无法记录原显示模式")?;
            let source = unsafe { mode.Anonymous.sourceMode };
            let source_key = (
                path.sourceInfo.adapterId.HighPart,
                path.sourceInfo.adapterId.LowPart,
                path.sourceInfo.id,
            );
            entries.push((
                Target {
                    identity,
                    x: source.position.x,
                    y: source.position.y,
                    width: source.width,
                    height: source.height,
                    rotation: path.targetInfo.rotation,
                    source_group: None,
                },
                source_key,
            ));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        if entries.is_empty() {
            return Err("缺少活动显示器".into());
        }
        let keys: Vec<_> = entries.iter().map(|(_, key)| *key).collect();
        let groups = canonical_source_groups(&keys);
        let mut displays: Vec<Target> = entries
            .into_iter()
            .zip(groups)
            .map(|((mut target, _), group)| {
                target.source_group = group;
                target
            })
            .collect();
        displays.sort();
        Ok(displays)
    }

    pub fn physical_desktop_sizes(&self) -> Vec<(u32, u32)> {
        let mut cache = IdentityCache::default();
        self.paths
            .iter()
            .filter(|path| !cache.is_mttvdd_path(path))
            .filter_map(|path| path_log_info(path, &self.modes).source_rect)
            .map(|(_, _, width, height)| (width, height))
            .collect()
    }

    pub fn primary_is_physical(&self) -> bool {
        self.primary_path()
            .is_some_and(|(path, _)| !is_mttvdd_path(path))
    }

    pub fn path_count(&self) -> usize {
        self.paths.len()
    }

    pub fn matches_primary_only(&self, now: &Topology) -> bool {
        let [actual] = now.paths.as_slice() else {
            return false;
        };
        let Some((wanted, wanted_src)) = self.primary_path() else {
            return false;
        };
        actual.targetInfo.adapterId.HighPart == wanted.targetInfo.adapterId.HighPart
            && actual.targetInfo.adapterId.LowPart == wanted.targetInfo.adapterId.LowPart
            && actual.targetInfo.id == wanted.targetInfo.id
            && now.primary_resolution() == Some((wanted_src.width, wanted_src.height))
    }

    /// Activate only the pre-privacy primary monitor transiently (without saving to the CCD
    /// database). Used when exiting privacy on multi-monitor setups so Sunshine drops MttVDD
    /// (or any transient secondary display) and locks onto the primary display before secondary
    /// monitors are re-attached.
    pub fn restore_primary_only(&self, log_dir: Option<&Path>) -> Result<()> {
        let (primary, source) = self
            .primary_path()
            .ok_or_else(|| "无法定位原主屏配置".to_string())?;
        let mut full_path = *primary;
        let mut full_modes = Vec::new();
        let src_old = unsafe { primary.sourceInfo.Anonymous.modeInfoIdx } as usize;
        if let Some(m) = self
            .modes
            .get(src_old)
            .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
        {
            full_path.sourceInfo.Anonymous.modeInfoIdx = full_modes.len() as u32;
            full_modes.push(*m);
        } else {
            full_path.sourceInfo.Anonymous.modeInfoIdx = MODE_IDX_INVALID;
        }
        let tgt_old = unsafe { primary.targetInfo.Anonymous.modeInfoIdx } as usize;
        if let Some(m) = self
            .modes
            .get(tgt_old)
            .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET)
        {
            full_path.targetInfo.Anonymous.modeInfoIdx = full_modes.len() as u32;
            full_modes.push(*m);
        } else {
            full_path.targetInfo.Anonymous.modeInfoIdx = MODE_IDX_INVALID;
        }
        let full = Self {
            paths: vec![full_path],
            modes: full_modes,
        };
        if full
            .apply_config(
                log_dir,
                "restore_primary_exact",
                "primary_only_exact",
                SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_APPLY,
            )
            .is_ok()
        {
            return Ok(());
        }
        if full
            .apply_config(
                log_dir,
                "restore_primary_allow_changes",
                "primary_only_allow_changes",
                SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_APPLY | SDC_ALLOW_CHANGES,
            )
            .is_ok()
        {
            return Ok(());
        }
        let mut source_path = normalized_path_without_target_mode(*primary, 0);
        source_path.targetInfo.rotation = normalize_rotation(primary.targetInfo.rotation);
        let mut mode = DISPLAYCONFIG_MODE_INFO::default();
        mode.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
        mode.id = source_path.sourceInfo.id;
        mode.adapterId = source_path.sourceInfo.adapterId;
        mode.Anonymous.sourceMode = source;
        let source_only = Self {
            paths: vec![source_path],
            modes: vec![mode],
        };
        source_only
            .apply_config(
                log_dir,
                "restore_primary_source_modes",
                "primary_only_source",
                SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_APPLY | SDC_ALLOW_CHANGES,
            )
            .map_err(|code| format_display_error("restore", code))
    }

    pub fn has_physical_output(&self) -> bool {
        let mut cache = IdentityCache::default();
        self.paths.iter().any(|p| !cache.is_mttvdd_path(p))
    }

    pub fn restore(&self, log_dir: Option<&Path>) -> Result<()> {
        if self
            .apply_config(
                log_dir,
                "restore_exact",
                "supplied_exact",
                SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_APPLY | SDC_SAVE_TO_DATABASE,
            )
            .is_ok()
        {
            return Ok(());
        }
        if self
            .apply_config(
                log_dir,
                "restore_allow_changes",
                "supplied_allow_changes",
                SDC_USE_SUPPLIED_DISPLAY_CONFIG
                    | SDC_APPLY
                    | SDC_ALLOW_CHANGES
                    | SDC_SAVE_TO_DATABASE,
            )
            .is_ok()
        {
            return Ok(());
        }

        // Physical outputs (especially DisplayPort/HDMI) may renegotiate target timings after
        // being disabled. Retain the exact multi-monitor source layout while letting Windows
        // negotiate fresh target modes, and write the restored layout back to the CCD database.
        let mut source_paths = self.paths.clone();
        let mut source_modes = Vec::new();
        let mut index_map: Vec<(usize, u32)> = Vec::new();
        for path in &mut source_paths {
            let old_idx = unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize;
            let new_idx =
                if let Some(&(_, mapped)) = index_map.iter().find(|&&(orig, _)| orig == old_idx) {
                    mapped
                } else if let Some(mode) = self
                    .modes
                    .get(old_idx)
                    .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
                {
                    let mapped = source_modes.len() as u32;
                    source_modes.push(*mode);
                    index_map.push((old_idx, mapped));
                    mapped
                } else {
                    MODE_IDX_INVALID
                };
            path.sourceInfo.Anonymous.modeInfoIdx = new_idx;
            path.targetInfo.Anonymous.modeInfoIdx = MODE_IDX_INVALID;
            path.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL::default();
            path.targetInfo.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_UNSPECIFIED;
        }
        let source_only = Self {
            paths: source_paths,
            modes: source_modes,
        };
        if source_only
            .apply_config(
                log_dir,
                "restore_source_modes",
                "supplied_source_only",
                SDC_USE_SUPPLIED_DISPLAY_CONFIG
                    | SDC_APPLY
                    | SDC_ALLOW_CHANGES
                    | SDC_SAVE_TO_DATABASE,
            )
            .is_ok()
        {
            return Ok(());
        }
        source_only
            .apply_config(
                log_dir,
                "restore_source_modes_force_enum",
                "supplied_source_only",
                SDC_USE_SUPPLIED_DISPLAY_CONFIG
                    | SDC_APPLY
                    | SDC_ALLOW_CHANGES
                    | SDC_SAVE_TO_DATABASE
                    | SDC_FORCE_MODE_ENUMERATION,
            )
            .map_err(|code| format_display_error("restore", code))
    }

    pub fn virtual_only_plan(log_dir: &Path, template: PrivacyDesktop) -> Result<VirtualPlan> {
        let primary = &template.path;
        let desktop = template.source;
        let all = Self::query(QDC_ALL_PATHS)?;
        let mut cache = IdentityCache::default();
        // A path whose identity could not be read must not be planned on: a privacy
        // layout built on a misidentified output would leave the physical screen unprotected.
        let mut candidates: Vec<_> = all
            .paths
            .iter()
            .copied()
            .filter(|path| cache.available_privacy_path(path) == Some(true))
            .collect();
        candidates.sort_by_key(|p| {
            candidate_sort_key(
                p.flags & DISPLAYCONFIG_PATH_ACTIVE != 0,
                p.targetInfo.id,
                p.sourceInfo.id,
            )
        });
        let secs = now_secs();
        append_display_log(
            log_dir,
            &format!(
                "{secs} phase=plan_start requested={}x{} all_paths={} all_modes={} mttvdd_candidates={}",
                desktop.width, desktop.height,
                all.paths.len(),
                all.modes.len(),
                candidates.len(),
            ),
        );
        if candidates.is_empty() {
            log_vdd_diagnostic_paths_for_topology(log_dir, secs, "plan_no_candidate_path", &all);
            return Err(
                "Windows 尚未提供防窥显示输出。请稍后再点“开启防窥模式”。如果 Windows 提示需要重启，请先重启电脑。".into(),
            );
        }

        let mut iter = virtual_plan_attempts(&candidates, &all.modes, primary, desktop).into_iter();
        let mut last_code = 0;
        while let Some(attempt) = iter.next() {
            match attempt.validate(log_dir) {
                Ok(()) => {
                    return Ok(VirtualPlan {
                        active: attempt,
                        fallbacks: iter.collect(),
                        desktop: template,
                    });
                }
                Err(code) => last_code = code,
            }
        }
        if last_code == 5 {
            return Err(format_display_error("validate", last_code));
        }
        Err(format!(
            "无法为虚拟屏校验原主屏的 {}×{} 分辨率。{}。",
            desktop.width,
            desktop.height,
            format_display_error("validate", last_code)
        ))
    }
}

fn virtual_plan_attempts(
    candidates: &[DISPLAYCONFIG_PATH_INFO],
    all_modes: &[DISPLAYCONFIG_MODE_INFO],
    primary: &DISPLAYCONFIG_PATH_INFO,
    desktop: DISPLAYCONFIG_SOURCE_MODE,
) -> Vec<PlanAttempt> {
    let mut attempts = Vec::new();
    for &raw in candidates {
        build_attempts_for_candidate(raw, all_modes, primary, desktop, &mut attempts);
    }
    let wanted = primary.targetInfo.refreshRate;
    // Preserve path and rotation preference within each group. A later path may
    // support the original rate even if the first path only works at its default.
    attempts.sort_by_key(|attempt| {
        let rate = attempt.topology.paths[0].targetInfo.refreshRate;
        !refresh_rate_equivalent(
            (rate.Numerator, rate.Denominator),
            (wanted.Numerator, wanted.Denominator),
        )
    });
    attempts
}

fn build_attempts_for_candidate(
    raw: DISPLAYCONFIG_PATH_INFO,
    all_modes: &[DISPLAYCONFIG_MODE_INFO],
    primary: &DISPLAYCONFIG_PATH_INFO,
    desktop: DISPLAYCONFIG_SOURCE_MODE,
    out: &mut Vec<PlanAttempt>,
) {
    let mut mode = DISPLAYCONFIG_MODE_INFO::default();
    mode.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
    mode.id = raw.sourceInfo.id;
    mode.adapterId = raw.sourceInfo.adapterId;
    mode.Anonymous.sourceMode = DISPLAYCONFIG_SOURCE_MODE {
        width: desktop.width,
        height: desktop.height,
        pixelFormat: DISPLAYCONFIG_PIXELFORMAT_32BPP,
        position: Default::default(),
    };
    // A portrait desktop may be available as a rotated landscape timing or as a
    // native portrait timing. Both must expose the same pixel grid to Explorer.
    let rotation = normalize_rotation(primary.targetInfo.rotation);
    let mut rotations = vec![rotation];
    if rotation != DISPLAYCONFIG_ROTATION_IDENTITY {
        rotations.push(DISPLAYCONFIG_ROTATION_IDENTITY);
    }
    let rates = refresh_rate_candidates(
        primary.targetInfo.refreshRate.Numerator,
        primary.targetInfo.refreshRate.Denominator,
    );
    for rotation in rotations {
        let mut path = normalized_path_without_target_mode(raw, 0);
        path.targetInfo.rotation = rotation;
        // Ask for a rate MttVDD actually exposes before falling back to an unspecified
        // rate: without SDC_ALLOW_CHANGES, an unsupported rational (the physical
        // panel's 143998/1000) fails validation and Windows then defaults the virtual
        // display to 60 Hz.
        for &(numerator, denominator) in &rates {
            let mut preferred = path;
            preferred.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL {
                Numerator: numerator,
                Denominator: denominator,
            };
            // SetDisplayConfig only accepts UNSPECIFIED scan lines with a 0/0 rate.
            // All target timings advertised by MttVDD use progressive scan.
            preferred.targetInfo.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
            out.push(PlanAttempt {
                topology: Topology {
                    paths: vec![preferred],
                    modes: vec![mode],
                },
                strategy: PlanStrategy::SuppliedSourceOnly,
                config_flags: SDC_USE_SUPPLIED_DISPLAY_CONFIG,
            });
        }
        out.push(PlanAttempt {
            topology: Topology {
                paths: vec![path],
                modes: vec![mode],
            },
            strategy: PlanStrategy::SuppliedSourceOnly,
            config_flags: SDC_USE_SUPPLIED_DISPLAY_CONFIG,
        });
        let target_idx = unsafe { raw.targetInfo.Anonymous.modeInfoIdx } as usize;
        if let Some(target) = all_modes
            .get(target_idx)
            .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET)
        {
            path.targetInfo.Anonymous.modeInfoIdx = 1;
            // With a supplied target mode, Windows takes the scan order and refresh
            // rate from its signal timing. Use those same values for ranking and logs.
            let signal = unsafe { target.Anonymous.targetMode.targetVideoSignalInfo };
            // A previous virtual-only desktop may have left a differently sized
            // timing in CCD. Reusing it would allow a scaled/letterboxed source.
            let expected = match rotation {
                DISPLAYCONFIG_ROTATION_ROTATE90 | DISPLAYCONFIG_ROTATION_ROTATE270 => {
                    (desktop.height, desktop.width)
                }
                _ => (desktop.width, desktop.height),
            };
            if (signal.activeSize.cx, signal.activeSize.cy) != expected {
                continue;
            }
            path.targetInfo.refreshRate = signal.vSyncFreq;
            path.targetInfo.scanLineOrdering = signal.scanLineOrdering;
            out.push(PlanAttempt {
                topology: Topology {
                    paths: vec![path],
                    modes: vec![mode, *target],
                },
                strategy: PlanStrategy::SuppliedFullModes,
                config_flags: SDC_USE_SUPPLIED_DISPLAY_CONFIG,
            });
        }
    }
}

fn normalized_path_without_target_mode(
    mut path: DISPLAYCONFIG_PATH_INFO,
    source_mode_idx: u32,
) -> DISPLAYCONFIG_PATH_INFO {
    path.flags = DISPLAYCONFIG_PATH_ACTIVE;
    path.sourceInfo.Anonymous.modeInfoIdx = source_mode_idx;
    path.targetInfo.Anonymous.modeInfoIdx = MODE_IDX_INVALID;
    path.targetInfo.rotation = normalize_rotation(path.targetInfo.rotation);
    path.targetInfo.scaling = normalize_scaling(path.targetInfo.scaling);
    path.targetInfo.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_UNSPECIFIED;
    path.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL::default();
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    fn requested_desktop(width: u32, height: u32) -> PrivacyDesktop {
        let mut path = DISPLAYCONFIG_PATH_INFO::default();
        path.targetInfo.rotation = DISPLAYCONFIG_ROTATION_IDENTITY;
        path.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL {
            Numerator: 144,
            Denominator: 1,
        };
        PrivacyDesktop {
            path,
            source: DISPLAYCONFIG_SOURCE_MODE {
                width,
                height,
                ..Default::default()
            },
            dpi_percent: None,
            temporary: false,
        }
    }

    fn single_output(w: u32, h: u32, rot: i32, num: u32, den: u32) -> Topology {
        let mut path = DISPLAYCONFIG_PATH_INFO::default();
        path.targetInfo.adapterId.LowPart = 0x5f41_39e9;
        path.targetInfo.id = 256;
        path.targetInfo.rotation = rot;
        path.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL {
            Numerator: num,
            Denominator: den,
        };
        let mut mode = DISPLAYCONFIG_MODE_INFO::default();
        mode.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
        mode.Anonymous.sourceMode.width = w;
        mode.Anonymous.sourceMode.height = h;
        Topology {
            paths: vec![path],
            modes: vec![mode],
        }
    }

    #[test]
    fn a_saved_virtual_primary_never_supplies_the_physical_desktop_size() {
        let mut original = single_output(3840, 2560, 1, 60, 1);
        let mut physical = single_output(2560, 1600, 1, 144, 1);
        physical.paths[0].targetInfo.id = 42;
        physical.paths[0].sourceInfo.Anonymous.modeInfoIdx = 1;
        physical.modes[0].Anonymous.sourceMode.position.x = -2560;
        original.paths.extend(physical.paths);
        original.modes.extend(physical.modes);

        let (path, source) = original
            .physical_source(|p| p.targetInfo.id == 256)
            .unwrap();
        assert_eq!(path.targetInfo.id, 42);
        assert_eq!((source.width, source.height), (2560, 1600));
        assert!(original.physical_source(|_| true).is_none());
        assert_eq!(original.primary_resolution(), Some((3840, 2560)));
    }

    #[test]
    fn remote_mode_candidates_preserve_target_source_and_rotation_and_never_scale() {
        let mut current = single_output(1600, 2560, DISPLAYCONFIG_ROTATION_ROTATE90, 144, 1);
        current.paths[0].sourceInfo.id = 19;
        let size = VirtualSize::parse("1200 1920").unwrap();
        let attempts = resize_attempts(&current.paths[0], size);
        assert!(!attempts.is_empty());
        for attempt in attempts {
            assert!(attempt.is_only_target(&current));
            let [p] = attempt.topology.paths.as_slice() else {
                panic!()
            };
            assert!(same_source(&current.paths[0], p));
            assert_eq!(p.targetInfo.scaling, DISPLAYCONFIG_SCALING_IDENTITY);
            assert_eq!(attempt.topology.primary_resolution(), Some(size.pixels()));
            assert_eq!(attempt.strategy, PlanStrategy::SuppliedSourceOnly);
            assert_eq!(attempt.config_flags, SDC_USE_SUPPLIED_DISPLAY_CONFIG);
        }
    }

    #[test]
    fn stale_virtual_timings_are_not_reused_for_a_different_desktop() {
        let desktop = requested_desktop(2560, 1600);
        let mut target = DISPLAYCONFIG_MODE_INFO::default();
        target.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_TARGET;
        target.Anonymous.targetMode.targetVideoSignalInfo.activeSize =
            DISPLAYCONFIG_2DREGION { cx: 3840, cy: 2560 };
        let attempts = virtual_plan_attempts(
            &[DISPLAYCONFIG_PATH_INFO::default()],
            &[target],
            &desktop.path,
            desktop.source,
        );
        assert!(!attempts.is_empty());
        assert!(attempts
            .iter()
            .all(|a| a.strategy == PlanStrategy::SuppliedSourceOnly
                && a.topology.primary_resolution() == Some((2560, 1600))));
    }

    #[test]
    fn only_the_confirmed_virtual_target_can_change_size_after_activation() {
        let original = single_output(2560, 1600, 1, 144, 1);
        let mut plan = VirtualPlan {
            active: PlanAttempt {
                topology: original.clone(),
                strategy: PlanStrategy::SuppliedSourceOnly,
                config_flags: SDC_USE_SUPPLIED_DISPLAY_CONFIG,
            },
            fallbacks: Vec::new(),
            desktop: requested_desktop(2560, 1600),
        };
        let dir = std::env::temp_dir().join(format!("flashlink-mode-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let saved = single_output(3840, 2560, 1, 144, 1);
        assert!(!plan.matches_exact(&saved));
        assert!(!plan.accept_desktop(&dir, &saved, DisplayCheck::Initial));
        assert!(plan.accept_desktop(&dir, &original, DisplayCheck::Initial));
        let changed = single_output(1920, 1200, 1, 120, 1);
        let mut other = changed.clone();
        other.paths[0].targetInfo.id += 1;
        let mut mirrored = changed.clone();
        mirrored.paths.push(other.paths[0]);
        let mut wrong_adapter = changed.clone();
        wrong_adapter.paths[0].targetInfo.adapterId.LowPart += 1;
        let mut invalid = changed.clone();
        invalid.paths[0].sourceInfo.Anonymous.modeInfoIdx = MODE_IDX_INVALID;
        for bad in [other, mirrored, wrong_adapter, invalid] {
            assert!(!plan.accept_desktop(&dir, &bad, DisplayCheck::Monitoring));
        }
        assert_eq!(
            plan.active.topology.primary_resolution(),
            Some((2560, 1600))
        );
        assert!(plan.accept_desktop(&dir, &changed, DisplayCheck::Monitoring));
        assert!(plan.matches_exact(&changed));
        assert_eq!(
            (plan.desktop.source.width, plan.desktop.source.height),
            (1920, 1200)
        );
        let rebuilt = virtual_plan_attempts(
            &[DISPLAYCONFIG_PATH_INFO::default()],
            &[],
            &plan.desktop.path,
            plan.desktop.source,
        );
        assert!(rebuilt
            .iter()
            .all(|a| a.topology.primary_resolution() == Some((1920, 1200))));
        assert_eq!(original.primary_resolution(), Some((2560, 1600)));
        let log = std::fs::read_to_string(dir.join(DISPLAY_LOG)).unwrap();
        assert!(log.contains("phase=private_mode_changed"));
        std::fs::remove_file(dir.join(DISPLAY_LOG)).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn matches_exact_checks_rotation_and_requested_refresh_rate() {
        let make = single_output;
        let plan = VirtualPlan {
            active: PlanAttempt {
                topology: make(3840, 2160, 1, 144, 1),
                strategy: PlanStrategy::SuppliedSourceOnly,
                config_flags: SDC_USE_SUPPLIED_DISPLAY_CONFIG,
            },
            fallbacks: Vec::new(),
            desktop: requested_desktop(3840, 2160),
        };
        assert!(plan.matches_exact(&make(3840, 2160, 1, 144, 1)));
        assert!(plan.matches_exact(&make(3840, 2160, 1, 288, 2)));
        // A physical panel's fractional rate is the same mode as the whole-Hz one MttVDD exposes.
        assert!(plan.matches_exact(&make(3840, 2160, 1, 143998, 1000)));
        assert!(plan.matches_exact(&make(3840, 2160, 1, 144001, 1000)));
        assert!(!plan.matches_exact(&make(3840, 2160, 1, 60, 1)));
        assert!(!plan.matches_exact(&make(3840, 2160, 2, 144, 1)));
        assert!(!plan.matches_exact(&make(1920, 1080, 1, 144, 1)));
    }

    #[test]
    fn an_unspecified_plan_rate_still_rejects_the_virtual_default_60hz() {
        let make = |num, den| single_output(3840, 2160, DISPLAYCONFIG_ROTATION_IDENTITY, num, den);
        let plan = VirtualPlan {
            active: PlanAttempt {
                topology: make(0, 0),
                strategy: PlanStrategy::SuppliedSourceOnly,
                config_flags: SDC_USE_SUPPLIED_DISPLAY_CONFIG,
            },
            fallbacks: Vec::new(),
            desktop: requested_desktop(3840, 2160),
        };
        // Windows defaulted the virtual display to 60 Hz. Treating that topology as
        // "already active" is what kept 4K 144 fps streaming capped at 60 fps.
        assert!(!plan.matches_exact(&make(60, 1)));
        assert!(!plan.matches_exact(&make(0, 0)));
        assert!(plan.matches_exact(&make(144, 1)));
        assert!(plan.matches_exact(&make(143998, 1000)));
    }

    #[test]
    fn waits_for_a_transition_before_deciding_the_refresh_rate() {
        for first in [None, Some(60)] {
            let mut readings = [first, Some(144)].into_iter();
            let settled = read_settled_refresh_rate(144, || {
                readings.next().unwrap().map(|hz| DISPLAYCONFIG_RATIONAL {
                    Numerator: hz,
                    Denominator: 1,
                })
            });
            assert_eq!(settled.unwrap().Numerator, 144);
        }
    }

    #[test]
    fn reads_back_each_applied_rate_before_accepting_a_downgrade() {
        let attempt = |id: u32, numerator: u32, denominator: u32| {
            let mut path = DISPLAYCONFIG_PATH_INFO::default();
            path.targetInfo.id = id;
            path.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL {
                Numerator: numerator,
                Denominator: denominator,
            };
            PlanAttempt {
                topology: Topology {
                    paths: vec![path],
                    modes: vec![],
                },
                strategy: PlanStrategy::SuppliedSourceOnly,
                config_flags: SDC_USE_SUPPLIED_DISPLAY_CONFIG,
            }
        };
        let make_plan = || VirtualPlan {
            active: attempt(0, 143998, 1000),
            fallbacks: vec![attempt(1, 144, 1), attempt(2, 0, 0)],
            desktop: requested_desktop(3840, 2160),
        };
        let dir =
            std::env::temp_dir().join(format!("flashlink-refresh-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (readbacks, expected_calls, expected_selection) in [
            ([Some(60), Some(144), None], 2, Some(1)), // The second path achieves 144 Hz.
            ([Some(60), None, None], 2, Some(0)),      // Keep 60 Hz if other strict paths fail.
            ([None, None, Some(60)], 3, Some(2)),      // Only the default works.
            ([None, None, None], 3, None),             // Propagate the error if every path fails.
        ] {
            let mut plan = make_plan();
            let mut calls = 0;
            let result = plan.apply_candidates(&dir, |candidate, already_validated| {
                assert_eq!(candidate.topology.paths[0].targetInfo.id as usize, calls);
                assert_eq!(already_validated, calls == 0);
                let observed = readbacks[calls];
                calls += 1;
                let hz = observed.ok_or_else(|| "rejected".to_owned())?;
                Ok(Some(DISPLAYCONFIG_RATIONAL {
                    Numerator: hz,
                    Denominator: 1,
                }))
            });
            assert_eq!(calls, expected_calls);
            if let Some(id) = expected_selection {
                result.unwrap();
                assert_eq!(plan.active.topology.paths[0].targetInfo.id, id);
            } else {
                assert_eq!(result.unwrap_err(), "rejected");
            }
        }
        let log = std::fs::read_to_string(dir.join(DISPLAY_LOG)).unwrap();
        assert!(log.contains("desired_hz=144 rr=60/1"));
        assert!(log.contains("desired_hz=144 rr=144/1"));
        std::fs::remove_file(dir.join(DISPLAY_LOG)).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn tries_matching_refresh_rates_on_every_path_and_rotation_before_falling_back() {
        let mut desktop = DISPLAYCONFIG_SOURCE_MODE::default();
        desktop.width = 2160;
        desktop.height = 3840;
        let mut primary = DISPLAYCONFIG_PATH_INFO::default();
        primary.targetInfo.rotation = DISPLAYCONFIG_ROTATION_ROTATE90;
        primary.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL {
            Numerator: 143998,
            Denominator: 1000,
        };
        let paths = [0, 1].map(|id| {
            let mut path = DISPLAYCONFIG_PATH_INFO::default();
            path.targetInfo.id = id;
            path.targetInfo.Anonymous.modeInfoIdx = id;
            path
        });
        let timings = [60, 144].map(|hz| {
            let mut mode = DISPLAYCONFIG_MODE_INFO::default();
            mode.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_TARGET;
            mode.Anonymous.targetMode.targetVideoSignalInfo.activeSize =
                DISPLAYCONFIG_2DREGION { cx: 3840, cy: 2160 };
            mode.Anonymous.targetMode.targetVideoSignalInfo.vSyncFreq = DISPLAYCONFIG_RATIONAL {
                Numerator: hz,
                Denominator: 1,
            };
            mode.Anonymous
                .targetMode
                .targetVideoSignalInfo
                .scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
            mode
        });
        let attempts = virtual_plan_attempts(&paths, &timings, &primary, desktop);
        let mut general_fallback_seen = false;
        let mut matching_cached_timing_seen = false;
        let mut slower_cached_timing_seen = false;
        for attempt in &attempts {
            let target = attempt.topology.paths[0].targetInfo;
            let rate = target.refreshRate;
            if rate.Numerator == 0 {
                assert_eq!(rate.Denominator, 0);
                assert_eq!(
                    target.scanLineOrdering,
                    DISPLAYCONFIG_SCANLINE_ORDERING_UNSPECIFIED
                );
            } else {
                assert_eq!(
                    target.scanLineOrdering,
                    DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE
                );
            }
            if rounded_refresh_hz(rate.Numerator, rate.Denominator) == Some(144) {
                assert!(
                    !general_fallback_seen,
                    "a 144 Hz option followed a lower-priority fallback"
                );
                matching_cached_timing_seen |= attempt.strategy == PlanStrategy::SuppliedFullModes;
            } else {
                general_fallback_seen = true;
                slower_cached_timing_seen |=
                    attempt.strategy == PlanStrategy::SuppliedFullModes && rate.Numerator == 60;
            }
        }
        assert!(matching_cached_timing_seen && slower_cached_timing_seen);
        let first = attempts[0].topology.paths[0].targetInfo;
        assert_eq!(
            (first.id, first.rotation, first.refreshRate.Numerator),
            (0, DISPLAYCONFIG_ROTATION_ROTATE90, 143998)
        );
        // The first path could validate at 0/0. Only the second path, with the
        // alternative native portrait timing, accepts the explicit whole-Hz rate.
        let usable = attempts
            .iter()
            .map(|a| a.topology.paths[0].targetInfo)
            .find(|t| {
                t.refreshRate.Numerator == 0
                    || (t.id == 1
                        && t.rotation == DISPLAYCONFIG_ROTATION_IDENTITY
                        && t.refreshRate.Numerator == 144
                        && t.refreshRate.Denominator == 1)
            })
            .unwrap();
        assert_eq!(usable.refreshRate.Numerator, 144);
    }

    #[test]
    fn every_virtual_candidate_preserves_the_original_primary_desktop() {
        // Secondary paths precede the primary, as can happen on docked laptops.
        for (width, height, rotation, multi) in [
            (1920, 1080, 1, false),
            (2560, 1600, 1, true),
            (3840, 2160, 1, true),
            (1600, 2560, 2, true),
            (5120, 1440, 1, false),
        ] {
            let mut desktop = DISPLAYCONFIG_SOURCE_MODE::default();
            desktop.width = width;
            desktop.height = height;
            let mut primary = DISPLAYCONFIG_PATH_INFO::default();
            primary.targetInfo.rotation = rotation;
            primary.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL {
                Numerator: 144,
                Denominator: 1,
            };
            let mut mode = DISPLAYCONFIG_MODE_INFO::default();
            mode.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
            mode.Anonymous.sourceMode = desktop;
            let mut original = Topology {
                paths: Vec::new(),
                modes: Vec::new(),
            };
            if multi {
                let mut other = desktop;
                other.width = 1920;
                other.height = 1200;
                other.position.x = -1920;
                let mut secondary_mode = mode;
                secondary_mode.Anonymous.sourceMode = other;
                original.paths.push(DISPLAYCONFIG_PATH_INFO::default());
                original.modes.push(secondary_mode);
            }
            primary.sourceInfo.Anonymous.modeInfoIdx = original.modes.len() as u32;
            original.paths.push(primary);
            original.modes.push(mode);
            let (p, src) = original.primary_path().unwrap();
            let mut candidates = Vec::new();
            build_attempts_for_candidate(
                DISPLAYCONFIG_PATH_INFO::default(),
                &[],
                p,
                src,
                &mut candidates,
            );
            assert_eq!(
                candidates[0].topology.paths[0].targetInfo.rotation,
                rotation
            );
            assert!(candidates
                .iter()
                .all(|c| c.topology.primary_resolution() == Some((width, height))));
            assert!(candidates.iter().any(|c| c.topology.paths[0]
                .targetInfo
                .refreshRate
                .Numerator
                == 0));
        }
    }

    #[test]
    #[ignore = "interactive hardware exercise; powers physical displays down for 45 seconds"]
    fn exercise_virtual_display_with_hotplug_and_restore() {
        assert_eq!(
            std::env::var("FLASHLINK_INTERACTIVE_TEST").as_deref(),
            Ok("yes")
        );
        let dir = std::env::temp_dir();
        let original = Topology::active().unwrap();
        let targets = original.targets().unwrap();
        let icons = crate::desktop_icons::DesktopIcons::capture().unwrap();
        let mut plan =
            Topology::virtual_only_plan(&dir, original.privacy_desktop().unwrap()).unwrap();
        let result = (|| -> Result<()> {
            plan.activate(&dir)?;
            if !plan.still_private(&dir, DisplayCheck::Initial) {
                return Err("unexpected initial virtual display".into());
            }
            let start = std::time::Instant::now();
            let mut repair = crate::privacy_time::DisplayRepair::default();
            let mut alignment = crate::desktop_icons::Alignment::default();
            while start.elapsed().as_secs() < 45 {
                if !plan.still_private(&dir, DisplayCheck::Monitoring) {
                    if !repair.can_repair(std::time::Instant::now()) {
                        return Err("virtual desktop did not recover".into());
                    }
                    if plan.reapply_if_known_displays(
                        &dir,
                        &targets,
                        ApplyPersistence::Transient,
                    )? {
                        repair.reapplied(std::time::Instant::now());
                    }
                    alignment = crate::desktop_icons::Alignment::default();
                    println!("reapplied at {:.2}s", start.elapsed().as_secs_f64());
                } else {
                    repair.verified();
                    alignment.update(&icons, plan.desktop_pixels());
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            Ok(())
        })();
        let mut restored = false;
        for _ in 0..30 {
            if original.restore(Some(&dir)).is_err()
                && restore_targets(Some(&dir), &targets).is_err()
                && !Topology::active().is_ok_and(|s| s.has_physical_output())
            {
                let _ = restore_database(Some(&dir));
            }
            if Topology::active()
                .and_then(|s| s.targets())
                .is_ok_and(|s| s == targets)
            {
                restored = true;
                icons.finish();
                println!("Restored layout: {:?}", icons.compare(true).unwrap());
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(350));
        }
        assert!(restored, "original display layout not yet restored");
        result.unwrap();
    }

    #[test]
    fn hardware_id_buffer_matches_nul_separated_mttvdd_ids() {
        let mut buf: Vec<u16> = r"PCI\VEN_1002&DEV_1681".encode_utf16().collect();
        buf.push(0);
        buf.extend(r"Root\MttVDD".encode_utf16());
        buf.extend([0, 0]);
        assert!(hardware_id_buffer_is_mttvdd(&buf, buf.len() * 2));

        let mut phys: Vec<u16> = r"PCI\VEN_1002&DEV_1681".encode_utf16().collect();
        phys.extend([0, 0]);
        assert!(!hardware_id_buffer_is_mttvdd(&phys, phys.len() * 2));
    }

    #[test]
    #[ignore = "read-only comparison against the active Windows desktop"]
    fn primary_pixels_match_windows_current_mode() {
        use windows_sys::Win32::Graphics::Gdi::{
            EnumDisplayDevicesW, EnumDisplaySettingsW, DEVMODEW, DISPLAY_DEVICEW,
            DISPLAY_DEVICE_PRIMARY_DEVICE, ENUM_CURRENT_SETTINGS,
        };
        let topology = Topology::active().unwrap();
        let primary = topology.primary_resolution().unwrap();
        if topology.primary_is_physical() {
            let desktop = topology.privacy_desktop().unwrap();
            assert_eq!(primary, (desktop.source.width, desktop.source.height));
            println!("Pre-privacy desktop DPI scale: {:?}%", desktop.dpi_percent);
        }
        let mut device = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        for index in 0.. {
            assert_ne!(
                unsafe { EnumDisplayDevicesW(ptr::null(), index, &mut device, 0) },
                0
            );
            if device.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0 {
                break;
            }
        }
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        assert_ne!(
            unsafe {
                EnumDisplaySettingsW(device.DeviceName.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode)
            },
            0
        );
        assert_eq!(primary, (mode.dmPelsWidth, mode.dmPelsHeight));
        println!("Primary desktop pixels: {}x{}", primary.0, primary.1);
    }

    #[test]
    #[ignore = "read-only live Windows CCD/SetupAPI probe on local displays"]
    fn probe_local_display_paths_readonly() {
        let dir = std::env::temp_dir().join(format!("flashlink-vdd-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let avail = Topology::privacy_target_available().unwrap();
        log_vdd_diagnostic_paths(&dir, 1700000000, "vdd_wait_path");
        let log = std::fs::read_to_string(dir.join(DISPLAY_LOG)).unwrap();
        println!("privacy_target_available={avail:?}\n{log}");
        assert!(log.contains("phase=vdd_wait_path"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and an installed MttVDD supporting the primary resolution"]
    fn validate_primary_resolution_on_local_virtual_display() {
        let original = Topology::active().unwrap();
        let desktop = original.privacy_desktop().unwrap();
        let primary = (desktop.source.width, desktop.source.height);
        let plan = Topology::virtual_only_plan(&std::env::temp_dir(), desktop).unwrap();
        // virtual_only_plan uses SDC_VALIDATE. Running this test must not switch displays.
        let selected = plan.active.topology.primary_resolution();
        let rate = plan.active.topology.paths[0].targetInfo.refreshRate;
        println!(
            "Primary desktop: {primary:?}, validated virtual desktop: {selected:?} refresh={}/{}",
            rate.Numerator, rate.Denominator
        );
        assert_eq!(selected, Some(primary));
    }
}

fn target_identity(path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
    use sha2::{Digest, Sha256};
    let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
    name.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as _;
    name.header.adapterId = path.targetInfo.adapterId;
    name.header.id = path.targetInfo.id;
    let e = unsafe { DisplayConfigGetDeviceInfo(&mut name.header) };
    let count = name
        .monitorDevicePath
        .iter()
        .position(|v| *v == 0)
        .unwrap_or(name.monitorDevicePath.len());
    if e != 0 || count == 0 {
        return None;
    }
    let raw = String::from_utf16_lossy(&name.monitorDevicePath[..count]).to_lowercase();
    Some(format!("{:x}", Sha256::digest(raw.as_bytes())))
}

fn apply_target_layout(
    log_dir: Option<&Path>,
    phase: &str,
    entries: &[(&Target, Vec<DISPLAYCONFIG_PATH_INFO>)],
    persistence: ApplyPersistence,
    normalize_origin: bool,
) -> Result<()> {
    let candidate_keys: Vec<Vec<(i32, u32, u32)>> = entries
        .iter()
        .map(|(_, paths)| {
            paths
                .iter()
                .map(|p| {
                    (
                        p.sourceInfo.adapterId.HighPart,
                        p.sourceInfo.adapterId.LowPart,
                        p.sourceInfo.id,
                    )
                })
                .collect()
        })
        .collect();
    let groups: Vec<Option<u32>> = entries.iter().map(|(t, _)| t.source_group).collect();
    let chosen = select_grouped_source_paths(&candidate_keys, &groups)
        .ok_or_else(|| "无法为恢复的显示器分配显示源路径".to_string())?;
    let mut positions: Vec<(i32, i32)> = entries.iter().map(|(t, _)| (t.x, t.y)).collect();
    if normalize_origin {
        normalize_origin_positions(&mut positions);
    }
    let mut paths = Vec::with_capacity(entries.len());
    let mut modes = Vec::with_capacity(entries.len());
    let mut source_mode_by_key: Vec<((i32, u32, u32), u32)> = Vec::new();
    for (idx, ((target, candidates), &choice)) in entries.iter().zip(&chosen).enumerate() {
        let selected = candidates[choice];
        let key = (
            selected.sourceInfo.adapterId.HighPart,
            selected.sourceInfo.adapterId.LowPart,
            selected.sourceInfo.id,
        );
        let mode_idx =
            if let Some(&(_, existing_idx)) = source_mode_by_key.iter().find(|&&(k, _)| k == key) {
                existing_idx
            } else {
                let new_idx = modes.len() as u32;
                let mut mode = DISPLAYCONFIG_MODE_INFO::default();
                mode.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
                mode.id = selected.sourceInfo.id;
                mode.adapterId = selected.sourceInfo.adapterId;
                mode.Anonymous.sourceMode = DISPLAYCONFIG_SOURCE_MODE {
                    width: target.width,
                    height: target.height,
                    pixelFormat: DISPLAYCONFIG_PIXELFORMAT_32BPP,
                    position: windows_sys::Win32::Foundation::POINTL {
                        x: positions[idx].0,
                        y: positions[idx].1,
                    },
                };
                modes.push(mode);
                source_mode_by_key.push((key, new_idx));
                new_idx
            };
        let mut path = normalized_path_without_target_mode(selected, mode_idx);
        path.targetInfo.rotation = normalize_rotation(target.rotation);
        paths.push(path);
    }
    let save = match persistence {
        ApplyPersistence::SaveToDatabase => SDC_SAVE_TO_DATABASE,
        ApplyPersistence::Transient => 0,
    };
    let topo = Topology { paths, modes };
    topo.apply_config(
        log_dir,
        phase,
        "targets_source_only",
        SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_APPLY | SDC_ALLOW_CHANGES | save,
    )
    .map_err(|code| format_display_error("restore", code))
}

/// Check whether every persisted display target is currently available in `QDC_ALL_PATHS`.
pub fn all_targets_available(wanted: &[Target]) -> bool {
    if wanted.is_empty() {
        return false;
    }
    let Ok(all) = Topology::query(QDC_ALL_PATHS) else {
        return false;
    };
    let mut available = std::collections::HashSet::new();
    for path in &all.paths {
        if path.targetInfo.targetAvailable != 0 {
            if let Some(id) = target_identity(path) {
                available.insert(id);
            }
        }
    }
    wanted.iter().all(|t| available.contains(&t.identity))
}

/// Rebuild and apply the pre-privacy display layout directly from persisted target identities
/// (`QDC_ALL_PATHS`), independent of adapter LUIDs or the CCD database.
///
/// Returns `Ok(true)` when all original targets were available and restored (saving back to the
/// CCD database). When an external monitor is still in standby/HPD-low, wakes any available
/// physical subset transiently (without modifying Set B's database) and returns `Ok(false)`.
pub fn restore_targets(log_dir: Option<&Path>, wanted: &[Target]) -> Result<bool> {
    if wanted.is_empty() {
        return Err("缺少待恢复的显示器记录".into());
    }
    let all = Topology::query(QDC_ALL_PATHS)?;
    let mut available_by_identity: std::collections::HashMap<String, Vec<DISPLAYCONFIG_PATH_INFO>> =
        std::collections::HashMap::new();
    for path in all.paths {
        if path.targetInfo.targetAvailable == 0 {
            continue;
        }
        if let Some(id) = target_identity(&path) {
            available_by_identity.entry(id).or_default().push(path);
        }
    }
    for paths in available_by_identity.values_mut() {
        paths.sort_by_key(|p| {
            candidate_sort_key(
                p.flags & DISPLAYCONFIG_PATH_ACTIVE != 0,
                p.targetInfo.id,
                p.sourceInfo.id,
            )
        });
    }

    let mut matched: Vec<(&Target, Vec<DISPLAYCONFIG_PATH_INFO>)> = Vec::new();
    for target in wanted {
        if let Some(paths) = available_by_identity.get(&target.identity) {
            matched.push((target, paths.clone()));
        }
    }
    if matched.len() == wanted.len() {
        apply_target_layout(
            log_dir,
            "restore_targets_full",
            &matched,
            ApplyPersistence::SaveToDatabase,
            false,
        )?;
        return Ok(true);
    }

    // External monitor may still be asleep (HPD low). If no physical monitor is active yet,
    // wake the available physical subset transiently to bring the GPU and sleeping monitor back
    // without polluting Set B's CCD database entry.
    if Topology::active().is_ok_and(|s| s.has_physical_output()) {
        return Ok(false);
    }
    let mut cache = IdentityCache::default();
    let physical: Vec<(&Target, Vec<DISPLAYCONFIG_PATH_INFO>)> = matched
        .into_iter()
        .filter_map(|(t, paths)| {
            let phys: Vec<_> = paths
                .into_iter()
                .filter(|p| !cache.is_mttvdd_path(p))
                .collect();
            (!phys.is_empty()).then_some((t, phys))
        })
        .collect();
    if !physical.is_empty() {
        apply_target_layout(
            log_dir,
            "restore_targets_wake_physical",
            &physical,
            ApplyPersistence::Transient,
            true,
        )?;
    }
    Ok(false)
}

pub fn restore_database(log_dir: Option<&Path>) -> Result<()> {
    // Fallback when neither the in-memory topology nor persisted target identities could be
    // reapplied (e.g. a sleeping external monitor left Windows on an untouched reduced set).
    let flags = SDC_APPLY | SDC_USE_DATABASE_CURRENT;
    let e = unsafe { SetDisplayConfig(0, ptr::null(), 0, ptr::null(), flags) };
    if let Some(dir) = log_dir {
        log_topology_call(
            dir,
            "restore_database",
            "database_current",
            flags,
            e,
            &[],
            &[],
        );
    }
    if e == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(e).to_string())
    }
}

pub fn log_vdd_lease(dir: &Path, action: &str, mode: &str, status: &str) {
    append_display_log(
        dir,
        &format!(
            "{} phase=vdd_lease action={action} mode={mode} status={status}",
            now_secs()
        ),
    );
}

pub fn wait_for_mttvdd_state(
    log_dir: &Path,
    expected_available: bool,
    timeout: Duration,
) -> Result<()> {
    let start = Instant::now();
    loop {
        // A failed query proves nothing: an unknown state must never count as reached, or a
        // virtual display that is still enabled would look disabled.
        let reached = Topology::privacy_target_available()
            .is_ok_and(|state| state == Some(expected_available));
        if reached {
            append_display_log(
                log_dir,
                &format!(
                    "{} phase=vdd_wait expected={} status=ok elapsed_ms={}",
                    now_secs(),
                    if expected_available { 1 } else { 0 },
                    start.elapsed().as_millis()
                ),
            );
            return Ok(());
        }
        if start.elapsed() >= timeout {
            let secs = now_secs();
            append_display_log(
                log_dir,
                &format!(
                    "{secs} phase=vdd_wait expected={} status=timeout elapsed_ms={}",
                    if expected_available { 1 } else { 0 },
                    start.elapsed().as_millis()
                ),
            );
            log_vdd_diagnostic_paths(log_dir, secs, "vdd_wait_path");
            return Err(if expected_available {
                "防窥显示启用后未能及时就绪，请重试。".into()
            } else {
                "等待防窥显示停用超时".into()
            });
        }
        thread::sleep(Duration::from_millis(100));
    }
}

pub fn log_repair_error(dir: &Path, reason: &str) {
    append_display_log(
        dir,
        &format!("{} phase=repair_failed detail={reason}", now_secs()),
    );
}

pub fn log_restore_recovered(dir: &Path, manual: bool) {
    append_display_log(
        dir,
        &format!(
            "{} phase=restore_recovered manual={}",
            now_secs(),
            if manual { 1 } else { 0 }
        ),
    );
}

struct Devices(HDEVINFO);
impl Drop for Devices {
    fn drop(&mut self) {
        unsafe {
            SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

#[derive(Clone, Copy)]
struct AdapterProbe {
    status: i32,
    bus: &'static str,
    identity: Option<bool>,
}

#[derive(Clone, Copy)]
struct TargetProbe {
    status: i32,
    tag: &'static str,
    parent: &'static str,
    identity: Option<bool>,
}

#[derive(Default)]
struct IdentityCache {
    adapters: HashMap<(i32, u32), AdapterProbe>,
    targets: HashMap<(i32, u32, u32), TargetProbe>,
}

impl IdentityCache {
    fn adapter_probe(&mut self, adapter: LUID) -> AdapterProbe {
        *self
            .adapters
            .entry((adapter.HighPart, adapter.LowPart))
            .or_insert_with(|| probe_adapter_mttvdd(adapter))
    }

    fn target_probe(&mut self, adapter: LUID, target_id: u32) -> TargetProbe {
        *self
            .targets
            .entry((adapter.HighPart, adapter.LowPart, target_id))
            .or_insert_with(|| probe_target_mttvdd(adapter, target_id))
    }

    /// `Some(true)` for FlashLink's virtual display path, `Some(false)` for anything else, and
    /// `None` when neither adapter nor target identity can confirm or rule it out. An unreadable
    /// identity must stay unknown: treating it as "not a virtual display" would let a recovery
    /// retire its journal while the display is still enabled.
    fn mttvdd_path_identity(&mut self, path: &DISPLAYCONFIG_PATH_INFO) -> Option<bool> {
        let adapter = self.adapter_probe(path.targetInfo.adapterId).identity;
        if adapter == Some(true) {
            return Some(true);
        }
        let target = self
            .target_probe(path.targetInfo.adapterId, path.targetInfo.id)
            .identity;
        combine_mttvdd_identity(adapter, target)
    }

    /// `Some(true)` when this path is an available privacy target, `Some(false)` when it is
    /// definitely not one, and `None` when the path behind it cannot be identified.
    fn available_privacy_path(&mut self, path: &DISPLAYCONFIG_PATH_INFO) -> Option<bool> {
        if path.targetInfo.targetAvailable == 0 {
            return Some(false);
        }
        self.mttvdd_path_identity(path)
    }

    fn is_mttvdd_path(&mut self, path: &DISPLAYCONFIG_PATH_INFO) -> bool {
        self.mttvdd_path_identity(path) == Some(true)
    }
}

fn is_mttvdd_path(path: &DISPLAYCONFIG_PATH_INFO) -> bool {
    IdentityCache::default().is_mttvdd_path(path)
}

fn wide_cstr_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

fn hardware_id_buffer_is_mttvdd(buf: &[u16], bytes: usize) -> bool {
    buf[..(bytes / 2).min(buf.len())]
        .split(|&c| c == 0)
        .any(|part| !part.is_empty() && is_mttvdd_hardware_id(&String::from_utf16_lossy(part)))
}

unsafe fn open_device_interface_node(device_path: &[u16]) -> Option<(Devices, SP_DEVINFO_DATA)> {
    if device_path.first().copied().unwrap_or(0) == 0 {
        return None;
    }
    let h = SetupDiCreateDeviceInfoList(ptr::null(), ptr::null_mut());
    if h == -1 {
        return None;
    }
    let set = Devices(h);
    let mut interface = SP_DEVICE_INTERFACE_DATA {
        cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as _,
        ..Default::default()
    };
    if SetupDiOpenDeviceInterfaceW(set.0, device_path.as_ptr(), 0, &mut interface) == 0 {
        return None;
    }
    let mut node = SP_DEVINFO_DATA {
        cbSize: size_of::<SP_DEVINFO_DATA>() as _,
        ..Default::default()
    };
    let mut bytes = 0;
    // As documented, this size query fills DeviceInfoData, even though detail is not requested.
    SetupDiGetDeviceInterfaceDetailW(set.0, &interface, ptr::null_mut(), 0, &mut bytes, &mut node);
    if node.DevInst == 0 {
        return None;
    }
    Some((set, node))
}

fn probe_adapter_mttvdd(adapter: LUID) -> AdapterProbe {
    // INDIRECT_WIRED also describes actual USB monitors. Identify the PnP hardware ID behind
    // the CCD adapter interface first, then fall back to target-level verification when a GPU
    // or WDDM stack exposes the virtual display under a non-MttVDD adapter LUID.
    let mut name = DISPLAYCONFIG_ADAPTER_NAME::default();
    name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME;
    name.header.size = size_of::<DISPLAYCONFIG_ADAPTER_NAME>() as _;
    name.header.adapterId = adapter;
    let status = unsafe { DisplayConfigGetDeviceInfo(&mut name.header) };
    if status != 0 {
        return AdapterProbe {
            status,
            bus: "err",
            identity: None,
        };
    }
    let path_str = wide_cstr_to_string(&name.adapterDevicePath);
    let bus = classify_device_bus(&path_str);
    let identity = unsafe {
        let Some((set, node)) = open_device_interface_node(&name.adapterDevicePath) else {
            return AdapterProbe {
                status,
                bus,
                identity: None,
            };
        };
        let mut ids = [0u16; 2048];
        let mut bytes = 0;
        if SetupDiGetDeviceRegistryPropertyW(
            set.0,
            &node,
            SPDRP_HARDWAREID,
            ptr::null_mut(),
            ids.as_mut_ptr().cast(),
            size_of_val(&ids) as _,
            &mut bytes,
        ) == 0
        {
            None
        } else {
            Some(hardware_id_buffer_is_mttvdd(&ids, bytes as usize))
        }
    };
    AdapterProbe {
        status,
        bus,
        identity,
    }
}

fn probe_target_parent_mttvdd(monitor_device_path: &[u16]) -> Option<bool> {
    unsafe {
        let (_set, node) = open_device_interface_node(monitor_device_path)?;
        let mut parent = 0u32;
        if CM_Get_Parent(&mut parent, node.DevInst, 0) != CR_SUCCESS || parent == 0 {
            return None;
        }
        let mut reg_type = 0u32;
        let mut ids = [0u16; 2048];
        let mut bytes = size_of_val(&ids) as u32;
        if CM_Get_DevNode_Registry_PropertyW(
            parent,
            CM_DRP_HARDWAREID,
            &mut reg_type,
            ids.as_mut_ptr().cast(),
            &mut bytes,
            0,
        ) != CR_SUCCESS
        {
            return None;
        }
        Some(hardware_id_buffer_is_mttvdd(&ids, bytes as usize))
    }
}

fn probe_target_mttvdd(adapter: LUID, target_id: u32) -> TargetProbe {
    let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
    name.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as _;
    name.header.adapterId = adapter;
    name.header.id = target_id;
    let status = unsafe { DisplayConfigGetDeviceInfo(&mut name.header) };
    if status != 0 {
        return TargetProbe {
            status,
            tag: "err",
            parent: "unknown",
            identity: None,
        };
    }
    let path_str = wide_cstr_to_string(&name.monitorDevicePath);
    if path_str.is_empty() {
        return TargetProbe {
            status,
            tag: "empty",
            parent: "empty",
            // No monitor interface is attached to this target, so target-level cannot confirm
            // MttVDD. An unreadable adapter still keeps the combined identity unknown.
            identity: Some(false),
        };
    }
    let tag = classify_monitor_path_tag(&path_str);
    let parent_is_vdd = probe_target_parent_mttvdd(&name.monitorDevicePath);
    let parent = match parent_is_vdd {
        Some(true) => "mttvdd",
        Some(false) => "other",
        None => "unknown",
    };
    let identity = if parent_is_vdd == Some(true) || is_mtt1337_monitor_path(&path_str) {
        Some(true)
    } else {
        parent_is_vdd
    };
    TargetProbe {
        status,
        tag,
        parent,
        identity,
    }
}

fn log_vdd_diagnostic_paths(log_dir: &Path, secs: u64, phase: &str) {
    match Topology::query(QDC_ALL_PATHS) {
        Ok(all) => log_vdd_diagnostic_paths_for_topology(log_dir, secs, phase, &all),
        Err(_) => {
            append_display_log(
                log_dir,
                &format!("{secs} phase={phase} status=query_failed"),
            );
        }
    }
}

fn log_vdd_diagnostic_paths_for_topology(log_dir: &Path, secs: u64, phase: &str, all: &Topology) {
    let mut selected: Vec<DISPLAYCONFIG_PATH_INFO> = Vec::new();
    for &path in &all.paths {
        let active = path.flags & DISPLAYCONFIG_PATH_ACTIVE != 0;
        let available = path.targetInfo.targetAvailable != 0;
        if !should_log_vdd_diagnostic_path(path.targetInfo.outputTechnology, available, active) {
            continue;
        }
        let key = (
            path.sourceInfo.adapterId.HighPart,
            path.sourceInfo.adapterId.LowPart,
            path.targetInfo.adapterId.HighPart,
            path.targetInfo.adapterId.LowPart,
            path.targetInfo.id,
        );
        if let Some(existing) = selected.iter_mut().find(|p| {
            (
                p.sourceInfo.adapterId.HighPart,
                p.sourceInfo.adapterId.LowPart,
                p.targetInfo.adapterId.HighPart,
                p.targetInfo.adapterId.LowPart,
                p.targetInfo.id,
            ) == key
        }) {
            let existing_active = existing.flags & DISPLAYCONFIG_PATH_ACTIVE != 0;
            let existing_avail = existing.targetInfo.targetAvailable != 0;
            if (active, available, Reverse(path.sourceInfo.id))
                > (
                    existing_active,
                    existing_avail,
                    Reverse(existing.sourceInfo.id),
                )
            {
                *existing = path;
            }
        } else {
            selected.push(path);
        }
    }
    if selected.is_empty() {
        append_display_log(
            log_dir,
            &format!(
                "{secs} phase={phase} status=empty all_paths={}",
                all.paths.len()
            ),
        );
        return;
    }
    selected.sort_by_key(|p| {
        let active = p.flags & DISPLAYCONFIG_PATH_ACTIVE != 0;
        let available = p.targetInfo.targetAvailable != 0;
        (
            !active,
            !available,
            p.targetInfo.adapterId.HighPart,
            p.targetInfo.adapterId.LowPart,
            p.targetInfo.id,
            p.sourceInfo.adapterId.HighPart,
            p.sourceInfo.adapterId.LowPart,
            p.sourceInfo.id,
        )
    });
    // Always keep every active or available path; bound inactive indirect paths so drivers
    // exposing dozens of idle indirect targets cannot crowd out the 256-line report tail.
    const MAX_INACTIVE_INDIRECT: usize = 16;
    let mut inactive_indirect = 0usize;
    selected.retain(|p| {
        let active = p.flags & DISPLAYCONFIG_PATH_ACTIVE != 0;
        let available = p.targetInfo.targetAvailable != 0;
        if active || available {
            true
        } else {
            inactive_indirect += 1;
            inactive_indirect <= MAX_INACTIVE_INDIRECT
        }
    });
    let mut cache = IdentityCache::default();
    for (idx, path) in selected.iter().enumerate() {
        let tgt_adapter = path.targetInfo.adapterId;
        let adapter_probe = cache.adapter_probe(tgt_adapter);
        let target_probe = cache.target_probe(tgt_adapter, path.targetInfo.id);
        let identity = combine_mttvdd_identity(adapter_probe.identity, target_probe.identity);
        let info = VddDiagnosticPathLogInfo {
            src_adapter_high: path.sourceInfo.adapterId.HighPart,
            src_adapter_low: path.sourceInfo.adapterId.LowPart,
            tgt_adapter_high: tgt_adapter.HighPart,
            tgt_adapter_low: tgt_adapter.LowPart,
            source_id: path.sourceInfo.id,
            target_id: path.targetInfo.id,
            output_technology: path.targetInfo.outputTechnology,
            target_available: path.targetInfo.targetAvailable != 0,
            active: path.flags & DISPLAYCONFIG_PATH_ACTIVE != 0,
            status_flags: path.targetInfo.statusFlags,
            adapter_name_status: adapter_probe.status,
            adapter_bus: adapter_probe.bus,
            adapter_identity: adapter_probe.identity,
            target_name_status: target_probe.status,
            target_tag: target_probe.tag,
            target_parent: target_probe.parent,
            identity,
        };
        append_display_log(
            log_dir,
            &format_vdd_diagnostic_path_log(secs, phase, idx, &info),
        );
    }
}
