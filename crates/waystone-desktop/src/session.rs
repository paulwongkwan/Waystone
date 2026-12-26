use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::model::{CoordSpace, DesktopError, ElementRecord, ImageMeta, Rect, RegionSpec};

pub const MAX_CACHED_APPS: usize = 16;
pub const MAX_CACHED_SCREEN_SHOTS: usize = 8;
pub const SNAPSHOT_TTL: Duration = Duration::from_secs(600);

/// Lightweight per-window session metadata. Never holds PNG or raw RGBA image buffers.
#[derive(Debug, Clone)]
pub struct CachedAppState {
    pub app_key: String,
    pub app_name: String,
    pub pid: u32,
    pub window_id: i64,
    pub window_bounds: Rect,
    pub image_meta: Option<Arc<ImageMeta>>,
    pub elements: Arc<Vec<ElementRecord>>,
    pub tree_hash: u64,
    pub ax_valid: bool,
    pub updated_at: Instant,
    pub process_start_time: Option<u64>,
    pub last_unverified_action_sig: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CachedScreenShot {
    pub bounds: Rect,
    pub image_meta: Arc<ImageMeta>,
    pub updated_at: Instant,
}

#[derive(Debug, Default)]
struct StoreInner {
    by_window: HashMap<i64, CachedAppState>,
    last_window_by_app: HashMap<String, i64>,
    screen_shots: HashMap<String, CachedScreenShot>,
}

#[derive(Debug, Default)]
pub struct SessionStore {
    inner: Mutex<StoreInner>,
}

impl SessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn normalize_key(app: &str) -> String {
        app.trim().to_ascii_lowercase()
    }

    pub fn put(&self, state: CachedAppState) {
        self.put_at(state, Instant::now());
    }

    fn put_at(&self, mut state: CachedAppState, now: Instant) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.updated_at = now;
        Self::prune_expired_locked(&mut inner, now);
        let wid = state.window_id;
        let app_key = state.app_key.clone();
        let pid_key = state.pid.to_string();
        let name_key = Self::normalize_key(&state.app_name);
        inner.by_window.insert(wid, state);
        if !app_key.is_empty() {
            inner.last_window_by_app.insert(app_key, wid);
        }
        if !name_key.is_empty() {
            inner.last_window_by_app.insert(name_key, wid);
        }
        inner.last_window_by_app.insert(pid_key, wid);
        Self::enforce_cap_locked(&mut inner);
    }

    /// Registers additional lookup aliases (e.g. executable name, `comm`, `WM_CLASS` tokens)
    /// pointing to an already-cached `window_id`.
    pub fn register_aliases(&self, window_id: i64, aliases: &[String]) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !inner.by_window.contains_key(&window_id) {
            return;
        }
        for raw in aliases {
            let cleaned = raw.replace('\0', " ");
            let norm = Self::normalize_key(&cleaned);
            if !norm.is_empty() {
                inner.last_window_by_app.insert(norm.clone(), window_id);
                for tok in norm.split_whitespace() {
                    if !tok.is_empty() {
                        inner
                            .last_window_by_app
                            .insert(tok.to_string(), window_id);
                    }
                }
            }
        }
    }

    pub fn get_by_window_id(&self, window_id: i64) -> Option<CachedAppState> {
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired_locked(&mut inner, now);
        if let Some(entry) = inner.by_window.get_mut(&window_id) {
            entry.updated_at = now;
            return Some(entry.clone());
        }
        None
    }

    pub fn get(&self, app: &str) -> Option<CachedAppState> {
        self.get_at(app, Instant::now())
    }

    fn get_at(&self, app: &str, now: Instant) -> Option<CachedAppState> {
        let key = Self::normalize_key(app);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired_locked(&mut inner, now);
        if let Ok(wid) = app.trim().parse::<i64>() {
            if let Some(entry) = inner.by_window.get_mut(&wid) {
                entry.updated_at = now;
                return Some(entry.clone());
            }
        }
        if let Some(&wid) = inner.last_window_by_app.get(&key) {
            if let Some(entry) = inner.by_window.get_mut(&wid) {
                entry.updated_at = now;
                return Some(entry.clone());
            }
        }
        let found_wid = inner
            .by_window
            .iter()
            .filter(|(_, v)| {
                v.app_key == key
                    || v.app_name.eq_ignore_ascii_case(app.trim())
                    || v.pid.to_string() == app.trim()
            })
            .max_by_key(|(_, v)| v.updated_at)
            .map(|(&wid, _)| wid);
        if let Some(wid) = found_wid {
            if let Some(entry) = inner.by_window.get_mut(&wid) {
                entry.updated_at = now;
                return Some(entry.clone());
            }
        }
        None
    }

    pub fn invalidate_ax(&self, app: &str) {
        let key = Self::normalize_key(app);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let target_wid = inner.last_window_by_app.get(&key).copied();
        if let Some(wid) = target_wid {
            if let Some(entry) = inner.by_window.get_mut(&wid) {
                entry.ax_valid = false;
                entry.elements = std::sync::Arc::new(Vec::new());
            }
        }
    }

    /// Updates screenshot metadata on an existing valid AX snapshot for `window_id` without wiping
    /// element handles, provided the bounds still match. Returns true if existing AX was preserved.
    pub fn update_screenshot_only(
        &self,
        _app: &str,
        window_id: i64,
        bounds: Rect,
        image_meta: Option<std::sync::Arc<ImageMeta>>,
    ) -> bool {
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired_locked(&mut inner, now);
        if let Some(entry) = inner.by_window.get_mut(&window_id) {
            let same_bounds = (entry.window_bounds.x - bounds.x).abs() < 2.0
                && (entry.window_bounds.y - bounds.y).abs() < 2.0
                && (entry.window_bounds.width - bounds.width).abs() < 2.0
                && (entry.window_bounds.height - bounds.height).abs() < 2.0;
            if entry.ax_valid && same_bounds && !entry.elements.is_empty() {
                entry.image_meta = image_meta;
                entry.updated_at = now;
                return true;
            }
        }
        false
    }

    /// Inserts an AX snapshot into the store keyed by `window_id`, unconditionally updating the
    /// active element handle space to match the last shown tree (even when truncated). Preserves
    /// `image_meta` from the previous entry for the same `window_id` when `state.image_meta` is
    /// `None` and bounds match.
    pub fn put_ax_snapshot(&self, mut state: CachedAppState) {
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired_locked(&mut inner, now);
        if state.image_meta.is_none() {
            if let Some(prev) = inner.by_window.get(&state.window_id) {
                let same_bounds = (prev.window_bounds.x - state.window_bounds.x).abs() < 2.0
                    && (prev.window_bounds.y - state.window_bounds.y).abs() < 2.0
                    && (prev.window_bounds.width - state.window_bounds.width).abs() < 2.0
                    && (prev.window_bounds.height - state.window_bounds.height).abs() < 2.0;
                if same_bounds {
                    state.image_meta = prev.image_meta.clone();
                }
            }
        }
        state.updated_at = now;
        let wid = state.window_id;
        let app_key = state.app_key.clone();
        let pid_key = state.pid.to_string();
        let name_key = Self::normalize_key(&state.app_name);
        inner.by_window.insert(wid, state);
        if !app_key.is_empty() {
            inner.last_window_by_app.insert(app_key, wid);
        }
        if !name_key.is_empty() {
            inner.last_window_by_app.insert(name_key, wid);
        }
        inner.last_window_by_app.insert(pid_key, wid);
        Self::enforce_cap_locked(&mut inner);
    }

    pub fn update_window_bounds(&self, window_id: i64, new_bounds: Rect) {
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired_locked(&mut inner, now);
        if let Some(entry) = inner.by_window.get_mut(&window_id) {
            let size_changed = (entry.window_bounds.width - new_bounds.width).abs() > 2.0
                || (entry.window_bounds.height - new_bounds.height).abs() > 2.0;
            entry.window_bounds = new_bounds;
            entry.updated_at = now;
            if size_changed {
                entry.image_meta = None;
            }
        }
    }

    pub fn remove_window(&self, window_id: i64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.by_window.remove(&window_id);
        inner.last_window_by_app.retain(|_, wid| *wid != window_id);
    }

    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.by_window.clear();
        inner.last_window_by_app.clear();
        inner.screen_shots.clear();
    }

    pub fn put_screen_screenshot(&self, bounds: Rect, image_meta: Arc<ImageMeta>) {
        if image_meta.screenshot_id.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired_locked(&mut inner, now);
        inner.screen_shots.insert(
            image_meta.screenshot_id.clone(),
            CachedScreenShot {
                bounds,
                image_meta,
                updated_at: now,
            },
        );
        while inner.screen_shots.len() > MAX_CACHED_SCREEN_SHOTS {
            if let Some(oldest) = inner
                .screen_shots
                .iter()
                .min_by_key(|(_, v)| v.updated_at)
                .map(|(k, _)| k.clone())
            {
                inner.screen_shots.remove(&oldest);
            } else {
                break;
            }
        }
    }

    pub fn get_screen_screenshot(&self, screenshot_id: &str) -> Option<CachedScreenShot> {
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired_locked(&mut inner, now);
        inner.screen_shots.get(screenshot_id).cloned()
    }

    pub fn get_fresh_tree_hash(&self, window_id: i64, max_age: Duration) -> Option<u64> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let entry = inner.by_window.get(&window_id)?;
        if entry.ax_valid && entry.tree_hash != 0 && entry.updated_at.elapsed() <= max_age {
            Some(entry.tree_hash)
        } else {
            None
        }
    }

    /// Records the last action signature for `window_id` when no visible state change occurred.
    /// Returns `true` if `sig` matches the previous unverified no-effect signature (duplicate retry).
    pub fn record_action_outcome(&self, window_id: i64, sig: String, changed: bool) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = inner.by_window.get_mut(&window_id) else {
            return false;
        };
        if changed {
            entry.last_unverified_action_sig = None;
            return false;
        }
        let is_dup = entry.last_unverified_action_sig.as_deref() == Some(sig.as_str());
        entry.last_unverified_action_sig = Some(sig);
        is_dup
    }

    pub fn get_screenshot(&self, screenshot_id: &str) -> Option<CachedAppState> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired_locked(&mut inner, Instant::now());
        inner
            .by_window
            .values()
            .find(|v| {
                v.image_meta
                    .as_ref()
                    .is_some_and(|m| m.screenshot_id == screenshot_id)
            })
            .cloned()
    }

    pub fn find_element(
        &self,
        app: &str,
        window_id: Option<i64>,
        index: usize,
        element_id: Option<&str>,
    ) -> Option<ElementRecord> {
        let state = window_id
            .and_then(|wid| self.get_by_window_id(wid))
            .or_else(|| self.get(app))?;
        if let Some(eid) = element_id.filter(|s| !s.is_empty()) {
            if let Some(found) = state.elements.iter().find(|e| e.element_id == eid) {
                return Some(found.clone());
            }
        }
        state.elements.iter().find(|e| e.index == index).cloned()
    }

    fn prune_expired_locked(inner: &mut StoreInner, now: Instant) {
        inner
            .by_window
            .retain(|_, v| now.saturating_duration_since(v.updated_at) <= SNAPSHOT_TTL);
        inner
            .last_window_by_app
            .retain(|_, wid| inner.by_window.contains_key(wid));
        inner
            .screen_shots
            .retain(|_, v| now.saturating_duration_since(v.updated_at) <= SNAPSHOT_TTL);
    }

    fn enforce_cap_locked(inner: &mut StoreInner) {
        while inner.by_window.len() > MAX_CACHED_APPS {
            if let Some(&oldest_wid) = inner
                .by_window
                .iter()
                .min_by_key(|(_, v)| v.updated_at)
                .map(|(wid, _)| wid)
            {
                inner.by_window.remove(&oldest_wid);
                inner
                    .last_window_by_app
                    .retain(|_, wid| *wid != oldest_wid);
            } else {
                break;
            }
        }
    }
}

/// Converts `(x, y)` in the requested `CoordSpace` into physical screen coordinates `(screen_x, screen_y)`.
pub fn resolve_point_to_screen(
    x: f64,
    y: f64,
    coord_space: CoordSpace,
    screenshot_id: Option<&str>,
    bounds: Rect,
    image_meta: Option<&ImageMeta>,
) -> Result<(f64, f64), DesktopError> {
    if !x.is_finite() || !y.is_finite() {
        return Err(DesktopError::invalid_args(
            "Coordinates `x` and `y` must be finite numbers",
        ));
    }
    match coord_space {
        CoordSpace::Window => Ok((bounds.x + x, bounds.y + y)),
        CoordSpace::Screen => Ok((x, y)),
        CoordSpace::Screenshot => {
            let meta = image_meta.ok_or_else(|| {
                DesktopError::state_unavailable(
                    "No cached screenshot for `coord_space: \"screenshot\"`; call `get_app_state` with include_screenshot=true first.",
                )
            })?;
            let req_sid = screenshot_id.map(str::trim).filter(|s| !s.is_empty());
            let Some(sid) = req_sid else {
                return Err(DesktopError::invalid_args(format!(
                    "`coord_space: \"screenshot\"` requires `screenshot_id` from a prior `get_app_state(include_screenshot: true)` call (latest for this window: `{}`).",
                    meta.screenshot_id
                )));
            };
            if meta.screenshot_id != sid {
                return Err(DesktopError::stale(format!(
                    "Screenshot id `{sid}` does not match latest screenshot `{}` for this window; pass the latest screenshot_id or take a fresh screenshot.",
                    meta.screenshot_id
                )));
            }
            if x < 0.0 || y < 0.0 || x >= meta.width as f64 || y >= meta.height as f64 {
                return Err(DesktopError::invalid_args(format!(
                    "Screenshot coordinate ({x:.0}, {y:.0}) is outside screenshot dimensions ({}x{})",
                    meta.width, meta.height
                )));
            }
            Ok(screenshot_to_screen_point(x, y, bounds, Some(meta)))
        }
        CoordSpace::Normalized => {
            if !(0.0..=1000.0).contains(&x) || !(0.0..=1000.0).contains(&y) {
                return Err(DesktopError::invalid_args(format!(
                    "Normalized coordinate ({x:.1}, {y:.1}) must be within 0..=1000"
                )));
            }
            let nx = x / 1000.0;
            let ny = y / 1000.0;
            if let Some(sid) = screenshot_id.map(str::trim).filter(|s| !s.is_empty()) {
                let meta = image_meta.ok_or_else(|| {
                    DesktopError::state_unavailable(
                        "No cached screenshot for `screenshot_id` with `coord_space: \"normalized\"`.",
                    )
                })?;
                if meta.screenshot_id != sid {
                    return Err(DesktopError::stale(format!(
                        "Screenshot id `{sid}` does not match latest screenshot `{}` for this window.",
                        meta.screenshot_id
                    )));
                }
                let region_w = meta.width as f64 * meta.scale_x.max(0.01);
                let region_h = meta.height as f64 * meta.scale_y.max(0.01);
                Ok((
                    bounds.x + meta.offset_x + nx * region_w,
                    bounds.y + meta.offset_y + ny * region_h,
                ))
            } else {
                Ok((bounds.x + nx * bounds.width, bounds.y + ny * bounds.height))
            }
        }
    }
}

/// Converts screenshot pixel coordinates `(x, y)` into physical screen coordinates
/// `(screen_x, screen_y)` using the last captured window bounds and screenshot scale factors.
pub fn screenshot_to_screen_point(
    x: f64,
    y: f64,
    bounds: Rect,
    image_meta: Option<&ImageMeta>,
) -> (f64, f64) {
    let (ox, oy, sx, sy) = image_meta
        .map(|m| (m.offset_x, m.offset_y, m.scale_x.max(0.01), m.scale_y.max(0.01)))
        .unwrap_or((0.0, 0.0, 1.0, 1.0));
    (bounds.x + ox + x * sx, bounds.y + oy + y * sy)
}

/// Resolves a `RegionSpec` (in `window`, `screen`, `screenshot`, or `normalized` 0..=1000 coordinates)
/// into a pixel crop rectangle relative to `origin_bounds` (`x >= 0, y >= 0, width >= 24, height >= 24`).
pub fn resolve_region_to_local_pixels(
    spec: &RegionSpec,
    origin_bounds: Rect,
    cached_meta: Option<&ImageMeta>,
) -> Result<Rect, DesktopError> {
    let r = spec.rect;
    if !r.x.is_finite() || !r.y.is_finite() || !r.width.is_finite() || !r.height.is_finite() {
        return Err(DesktopError::invalid_args(
            "`region` coordinates must be finite numbers",
        ));
    }
    if r.width <= 0.0 || r.height <= 0.0 {
        return Err(DesktopError::invalid_args(
            "`region` width and height must be > 0",
        ));
    }
    let resolved = match spec.coord_space {
        CoordSpace::Window => {
            if r.x < 0.0 || r.y < 0.0 {
                return Err(DesktopError::invalid_args(
                    "`region` x and y must be >= 0 (relative to the captured origin)",
                ));
            }
            r
        }
        CoordSpace::Screen => Rect {
            x: (r.x - origin_bounds.x).max(0.0),
            y: (r.y - origin_bounds.y).max(0.0),
            width: r.width,
            height: r.height,
        },
        CoordSpace::Screenshot => {
            let meta = cached_meta.ok_or_else(|| {
                DesktopError::state_unavailable(
                    "No cached screenshot for `region.coord_space: \"screenshot\"`; pass a valid `screenshot_id` from a prior capture.",
                )
            })?;
            let req_sid = spec
                .screenshot_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(sid) = req_sid else {
                return Err(DesktopError::invalid_args(format!(
                    "`region.coord_space: \"screenshot\"` requires `region.screenshot_id` (latest: `{}`).",
                    meta.screenshot_id
                )));
            };
            if meta.screenshot_id != sid {
                return Err(DesktopError::stale(format!(
                    "Region screenshot_id `{sid}` does not match cached screenshot `{}`.",
                    meta.screenshot_id
                )));
            }
            if r.x < 0.0 || r.y < 0.0 || r.x >= meta.width as f64 || r.y >= meta.height as f64 {
                return Err(DesktopError::invalid_args(format!(
                    "Region origin ({:.0}, {:.0}) is outside screenshot dimensions ({}x{})",
                    r.x, r.y, meta.width, meta.height
                )));
            }
            let sx = meta.scale_x.max(0.01);
            let sy = meta.scale_y.max(0.01);
            Rect {
                x: (meta.offset_x + r.x * sx).max(0.0),
                y: (meta.offset_y + r.y * sy).max(0.0),
                width: r.width * sx,
                height: r.height * sy,
            }
        }
        CoordSpace::Normalized => {
            if r.x < 0.0
                || r.y < 0.0
                || r.x > 1000.0
                || r.y > 1000.0
                || r.width > 1000.0
                || r.height > 1000.0
            {
                return Err(DesktopError::invalid_args(
                    "`region` normalized coordinates must be within 0..=1000",
                ));
            }
            if let Some(sid) = spec
                .screenshot_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let meta = cached_meta.ok_or_else(|| {
                    DesktopError::state_unavailable(
                        "No cached screenshot for `region.screenshot_id` with `coord_space: \"normalized\"`.",
                    )
                })?;
                if meta.screenshot_id != sid {
                    return Err(DesktopError::stale(format!(
                        "Region screenshot_id `{sid}` does not match cached screenshot `{}`.",
                        meta.screenshot_id
                    )));
                }
                let base_w = meta.width as f64 * meta.scale_x.max(0.01);
                let base_h = meta.height as f64 * meta.scale_y.max(0.01);
                Rect {
                    x: (meta.offset_x + (r.x / 1000.0) * base_w).max(0.0),
                    y: (meta.offset_y + (r.y / 1000.0) * base_h).max(0.0),
                    width: (r.width / 1000.0) * base_w,
                    height: (r.height / 1000.0) * base_h,
                }
            } else {
                Rect {
                    x: ((r.x / 1000.0) * origin_bounds.width).max(0.0),
                    y: ((r.y / 1000.0) * origin_bounds.height).max(0.0),
                    width: (r.width / 1000.0) * origin_bounds.width,
                    height: (r.height / 1000.0) * origin_bounds.height,
                }
            }
        }
    };
    if resolved.width < 24.0 || resolved.height < 24.0 {
        return Err(DesktopError::invalid_args(format!(
            "Resolved `region` dimensions ({:.0}x{:.0} px) must be >= 24x24 physical pixels",
            resolved.width, resolved.height
        )));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_state(key: &str, pid: u32, now: Instant) -> CachedAppState {
        CachedAppState {
            app_key: key.to_string(),
            app_name: key.to_string(),
            pid,
            window_id: pid as i64,
            window_bounds: Rect {
                x: 100.0,
                y: 200.0,
                width: 1920.0,
                height: 1080.0,
            },
            image_meta: Some(Arc::new(ImageMeta {
                width: 960,
                height: 540,
                scale_x: 2.0,
                scale_y: 2.0,
                offset_x: 0.0,
                offset_y: 0.0,
                raw_bytes: 10_000,
                budget_scaled: false,
                max_image_bytes: 110_000,
                screenshot_id: "ss-1".into(),
                is_region: false,
                mime_type: "image/jpeg".into(),
                image_hash: String::new(),
                changed_regions: Vec::new(),
                changed_ratio: None,
                patch_grid: Vec::new(),
            })),
            elements: Arc::new(Vec::new()),
            tree_hash: 0,
            ax_valid: true,
            updated_at: now,
            process_start_time: None,
            last_unverified_action_sig: None,
        }
    }

    #[test]
    fn session_store_enforces_lru_cap_and_ttl() {
        let store = SessionStore::new();
        let t0 = Instant::now();
        for i in 0..(MAX_CACHED_APPS as u32 + 2) {
            store.put_at(
                dummy_state(&format!("app{i}"), i + 1, t0),
                t0 + Duration::from_secs(i as u64),
            );
        }
        // Only the MAX_CACHED_APPS most recent entries remain (app2..app17).
        assert!(store
            .get_at("app0", t0 + Duration::from_secs(20))
            .is_none());
        assert!(store
            .get_at("app1", t0 + Duration::from_secs(20))
            .is_none());
        assert!(store
            .get_at("app2", t0 + Duration::from_secs(20))
            .is_some());

        // After TTL expires, entries are pruned.
        let expired = t0 + SNAPSHOT_TTL + Duration::from_secs(30);
        assert!(store.get_at("app17", expired).is_none());
    }

    #[test]
    fn session_store_isolates_multiple_windows_under_same_app_name() {
        let store = SessionStore::new();
        let now = Instant::now();
        let mut s1 = dummy_state("chrome", 100, now);
        s1.window_id = 1001;
        s1.elements = Arc::new(vec![ElementRecord {
            index: 1,
            element_id: "aid:Edit:first".into(),
            runtime_id: vec![],
            automation_id: "first".into(),
            name: "First".into(),
            name_digest: "1111".into(),
            role: "Edit".into(),
            class_name: String::new(),
            value: None,
            is_enabled: true,
            is_focused: false,
            is_password: false,
            toggle_state: None,
            expand_state: None,
            is_selected: None,
            is_read_only: None,
            is_offscreen: false,
            native_hwnd: 0,
            window_hwnd: 1001,
            bounds: None,
            actions: vec![],
        }]);
        let mut s2 = dummy_state("chrome", 200, now);
        s2.window_id = 2002;
        s2.elements = Arc::new(vec![ElementRecord {
            index: 1,
            element_id: "aid:Edit:second".into(),
            runtime_id: vec![],
            automation_id: "second".into(),
            name: "Second".into(),
            name_digest: "2222".into(),
            role: "Edit".into(),
            class_name: String::new(),
            value: None,
            is_enabled: true,
            is_focused: false,
            is_password: false,
            toggle_state: None,
            expand_state: None,
            is_selected: None,
            is_read_only: None,
            is_offscreen: false,
            native_hwnd: 0,
            window_hwnd: 2002,
            bounds: None,
            actions: vec![],
        }]);
        store.put_ax_snapshot(s1);
        store.put_ax_snapshot(s2);

        assert_eq!(
            store.get_by_window_id(1001).unwrap().elements[0].automation_id,
            "first"
        );
        assert_eq!(
            store.get_by_window_id(2002).unwrap().elements[0].automation_id,
            "second"
        );
    }

    #[test]
    fn screenshot_to_screen_point_and_region_guards_work() {
        let bounds = Rect {
            x: 100.0,
            y: 50.0,
            width: 2560.0,
            height: 1440.0,
        };
        let meta = ImageMeta {
            width: 1280,
            height: 720,
            scale_x: 2.0,
            scale_y: 2.0,
            offset_x: 0.0,
            offset_y: 0.0,
            raw_bytes: 10_000,
            budget_scaled: false,
            max_image_bytes: 110_000,
            screenshot_id: "ss-10".into(),
            is_region: false,
            mime_type: "image/png".into(),
            image_hash: String::new(),
            changed_regions: Vec::new(),
            changed_ratio: None,
            patch_grid: Vec::new(),
        };
        let (sx, sy) = screenshot_to_screen_point(300.0, 150.0, bounds, Some(&meta));
        assert!((sx - 700.0).abs() < 1e-6);
        assert!((sy - 350.0).abs() < 1e-6);

        let cropped_meta = ImageMeta {
            width: 400,
            height: 300,
            scale_x: 2.0,
            scale_y: 2.0,
            offset_x: 500.0,
            offset_y: 200.0,
            raw_bytes: 8_000,
            budget_scaled: false,
            max_image_bytes: 110_000,
            screenshot_id: "ss-11".into(),
            is_region: true,
            mime_type: "image/jpeg".into(),
            image_hash: String::new(),
            changed_regions: Vec::new(),
            changed_ratio: None,
            patch_grid: Vec::new(),
        };
        let (cx, cy) = screenshot_to_screen_point(50.0, 25.0, bounds, Some(&cropped_meta));
        assert!((cx - 700.0).abs() < 1e-6);
        assert!((cy - 300.0).abs() < 1e-6);

        // Region crop rejected without matching screenshot_id
        assert!(resolve_point_to_screen(
            50.0,
            25.0,
            CoordSpace::Screenshot,
            None,
            bounds,
            Some(&cropped_meta)
        )
        .is_err());

        // Mismatched screenshot_id rejected
        assert!(resolve_point_to_screen(
            50.0,
            25.0,
            CoordSpace::Screenshot,
            Some("ss-999"),
            bounds,
            Some(&cropped_meta)
        )
        .is_err());

        // Matching screenshot_id succeeds
        let (rx, ry) = resolve_point_to_screen(
            50.0,
            25.0,
            CoordSpace::Screenshot,
            Some("ss-11"),
            bounds,
            Some(&cropped_meta),
        )
        .unwrap();
        assert!((rx - 700.0).abs() < 1e-6);
        assert!((ry - 300.0).abs() < 1e-6);

        // Out-of-bounds screenshot coordinate rejected
        assert!(resolve_point_to_screen(
            500.0,
            25.0,
            CoordSpace::Screenshot,
            Some("ss-11"),
            bounds,
            Some(&cropped_meta)
        )
        .is_err());
    }

    #[test]
    fn put_ax_snapshot_replaces_handles_and_preserves_image_meta() {
        let store = SessionStore::new();
        let now = Instant::now();
        let mut s1 = dummy_state("waystone", 42, now);
        s1.elements = Arc::new(vec![
            ElementRecord {
                index: 1,
                element_id: "el:Window:unnamed#1".into(),
                runtime_id: vec![],
                automation_id: String::new(),
                name: String::new(),
                name_digest: String::new(),
                role: "Window".into(),
                class_name: String::new(),
                value: None,
                is_enabled: true,
                is_focused: false,
                is_password: false,
                toggle_state: None,
                expand_state: None,
                is_selected: None,
                is_read_only: None,
                is_offscreen: false,
                native_hwnd: 0,
                window_hwnd: 42,
                bounds: None,
                actions: vec![],
            };
            5
        ]);
        store.put_ax_snapshot(s1);

        let mut s2 = dummy_state("waystone", 42, now);
        s2.image_meta = None;
        s2.elements = Arc::new(vec![ElementRecord {
            index: 1,
            element_id: "el:Window:unnamed#1".into(),
            runtime_id: vec![],
            automation_id: String::new(),
            name: String::new(),
            name_digest: String::new(),
            role: "Window".into(),
            class_name: String::new(),
            value: None,
            is_enabled: true,
            is_focused: false,
            is_password: false,
            toggle_state: None,
            expand_state: None,
            is_selected: None,
            is_read_only: None,
            is_offscreen: false,
            native_hwnd: 0,
            window_hwnd: 42,
            bounds: None,
            actions: vec![],
        }]);
        store.put_ax_snapshot(s2);

        let cur = store.get("waystone").unwrap();
        assert_eq!(cur.elements.len(), 1);
        assert!(cur.image_meta.is_some());

        assert!(store.update_screenshot_only("waystone", 42, cur.window_bounds, None));
        assert_eq!(store.get("waystone").unwrap().elements.len(), 1);
    }

    #[test]
    fn normalized_coords_and_duplicate_action_tracking_work() {
        let bounds = Rect {
            x: 100.0,
            y: 50.0,
            width: 2000.0,
            height: 1000.0,
        };
        let (sx, sy) = resolve_point_to_screen(500.0, 250.0, CoordSpace::Normalized, None, bounds, None).unwrap();
        assert!((sx - 1100.0).abs() < 1e-6);
        assert!((sy - 300.0).abs() < 1e-6);

        assert!(resolve_point_to_screen(1001.0, 10.0, CoordSpace::Normalized, None, bounds, None).is_err());

        let store = SessionStore::new();
        store.put(dummy_state("app", 77, Instant::now()));
        assert!(!store.record_action_outcome(77, "click:10,20".into(), false));
        assert!(store.record_action_outcome(77, "click:10,20".into(), false));
        assert!(!store.record_action_outcome(77, "click:10,20".into(), true));
        assert!(!store.record_action_outcome(77, "click:10,20".into(), false));
    }

    #[test]
    fn register_aliases_enables_executable_name_lookup() {
        let store = SessionStore::new();
        let mut s = dummy_state("Upload Section - Dreamstime - Chromium", 555, Instant::now());
        s.window_id = 9001;
        store.put(s);
        assert!(store.get("chrome").is_none());
        store.register_aliases(9001, &["chrome".into(), "chromium\0Chromium".into()]);
        assert_eq!(store.get("chrome").unwrap().window_id, 9001);
        assert_eq!(store.get("chromium").unwrap().window_id, 9001);
    }

    #[test]
    fn resolve_point_to_screen_rejects_non_finite_coords() {
        let bounds = Rect {
            x: 0.0,
            y: 0.0,
            width: 1000.0,
            height: 800.0,
        };
        for space in [
            CoordSpace::Window,
            CoordSpace::Screen,
            CoordSpace::Normalized,
            CoordSpace::Screenshot,
        ] {
            assert!(resolve_point_to_screen(f64::NAN, 10.0, space, None, bounds, None).is_err());
            assert!(resolve_point_to_screen(10.0, f64::INFINITY, space, None, bounds, None).is_err());
            assert!(
                resolve_point_to_screen(f64::NEG_INFINITY, 10.0, space, None, bounds, None)
                    .is_err()
            );
        }
    }
}
