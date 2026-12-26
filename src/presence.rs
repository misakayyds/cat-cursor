//! Pure, cross-platform fullscreen & cursor-capture presence policy.
//!
//! Fixes `v0.4.0`'s D3D-exclusive-only check by combining:
//! - True fullscreen window geometry (DWM extended frame bounds vs monitor & work area,
//!   handling borderless fullscreen games, Chrome/Edge/Firefox HTML5 fullscreen video,
//!   PotPlayer/VLC/MPV, UWP fullscreen, auto-hide taskbar, and multi-monitor setups).
//! - Direct3D exclusive fullscreen (`QUNS_RUNNING_D3D_FULL_SCREEN`).
//! - Cursor suppression / center-locking detection (`ShowCursor(FALSE)`, `SetCursor(NULL)`,
//!   tight `ClipCursor`, and raw-input motion while cursor is pinned to window center),
//!   with explicit guards against Windows "Hide pointer while typing", screen-edge bumps,
//!   and normal desktop mouse shakes.
//! - Pointer recovery detection so the cat runs off-screen along a random route when
//!   entering fullscreen or cursor-captured gameplay/video, and runs back to the pointer
//!   when the pointer recovers or fullscreen exits.

/// Debounce before returning when the cursor recovers inside a fullscreen app/video (ms).
pub const CURSOR_RECOVER_DEBOUNCE_MS: f64 = 220.0;
/// Debounce before returning when exiting fullscreen / Alt+Tabbing away (ms).
pub const FULLSCREEN_EXIT_DEBOUNCE_MS: f64 = 140.0;
/// Debounce before returning from a windowed cursor-captured game (ms).
pub const WINDOWED_RECOVER_DEBOUNCE_MS: f64 = 180.0;

/// Minimum continuous cursor-capture duration inside fullscreen before latching pointer-recovery (ms).
/// Guards against 1-frame loading-screen cursor flickers in cursor-always-visible fullscreen games.
pub const FS_CAPTURE_LATCH_MS: f64 = 150.0;

const MOTION_WINDOW_MS: f64 = 220.0;
const MOTION_BUCKETS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    #[inline]
    pub const fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    #[inline]
    pub const fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    #[inline]
    pub fn center(self) -> (f32, f32) {
        (
            (self.left as f32 + self.right as f32) * 0.5,
            (self.top as f32 + self.bottom as f32) * 0.5,
        )
    }

    #[inline]
    pub const fn covers_with_tolerance(self, other: Self, tol: i32) -> bool {
        self.left <= other.left.saturating_add(tol)
            && self.top <= other.top.saturating_add(tol)
            && self.right >= other.right.saturating_sub(tol)
            && self.bottom >= other.bottom.saturating_sub(tol)
    }

    #[inline]
    pub fn contains_with_margin(self, x: f32, y: f32, margin: f32) -> bool {
        x >= self.left as f32 + margin
            && x <= self.right as f32 - margin
            && y >= self.top as f32 + margin
            && y <= self.bottom as f32 - margin
    }

    #[inline]
    pub const fn to_f32_array(self) -> [f32; 4] {
        [
            self.left as f32,
            self.top as f32,
            self.right as f32,
            self.bottom as f32,
        ]
    }
}

/// Geometry and style inputs extracted from the current foreground Win32 window.
#[derive(Debug, Clone, Copy)]
pub struct FullscreenCandidate {
    pub win_rect: ScreenRect,
    pub monitor_rect: ScreenRect,
    pub work_rect: ScreenRect,
    pub has_caption_or_thickframe: bool,
    pub is_uwp_frame: bool,
    pub is_shell_or_self: bool,
    pub is_visible_uncloaked: bool,
    pub cursor_on_same_monitor: bool,
    pub quns_busy: bool,
}

/// Returns `true` if `c` represents a genuine fullscreen window covering its monitor
/// (e.g., borderless fullscreen game, browser HTML5/F11 fullscreen video, VLC/PotPlayer/MPV,
/// or UWP fullscreen), while rejecting desktop shells, minimized/cloaked windows, normal
/// maximized windows (including with auto-hide taskbar or taskbar-free secondary monitors),
/// and windows on a different monitor than the cursor.
pub fn is_window_fullscreen(c: &FullscreenCandidate) -> bool {
    if c.is_shell_or_self || !c.is_visible_uncloaked || !c.cursor_on_same_monitor {
        return false;
    }
    if c.monitor_rect.width() <= 0 || c.monitor_rect.height() <= 0 {
        return false;
    }
    if !c.win_rect.covers_with_tolerance(c.monitor_rect, 3) {
        return false;
    }

    // Check whether a taskbar reserves space on this monitor (>= 8px inset from rcMonitor).
    let taskbar_visible = (c.work_rect.left - c.monitor_rect.left) >= 8
        || (c.work_rect.top - c.monitor_rect.top) >= 8
        || (c.monitor_rect.right - c.work_rect.right) >= 8
        || (c.monitor_rect.bottom - c.work_rect.bottom) >= 8;

    if taskbar_visible {
        // Normal maximized windows fit inside rcWork and never cover the taskbar;
        // covering the full rcMonitor when a taskbar is visible unambiguously means fullscreen.
        true
    } else {
        // Auto-hide taskbar or secondary monitor with no taskbar (rcWork ~= rcMonitor):
        // Normal maximized windows retain WS_CAPTION / WS_THICKFRAME, whereas Chrome/Edge/Firefox
        // fullscreen video, VLC/PotPlayer/MPV, and borderless games strip both.
        // UWP ApplicationFrameWindow fullscreen keeps frame styles on some builds but sets QUNS_BUSY.
        !c.has_caption_or_thickframe || (c.is_uwp_frame && c.quns_busy)
    }
}

/// Platform-neutral snapshot sampled at ~15-20 Hz by the Win32 backend.
#[derive(Debug, Clone, Copy)]
pub struct PresenceSnapshot {
    pub enabled: bool,
    pub d3d_exclusive: bool,
    pub fullscreen_window: bool,
    pub fg_hwnd: isize,
    pub fg_rect: ScreenRect,
    pub monitor_rect: ScreenRect,
    pub cursor_hidden: bool,
    pub cursor_clipped_tiny: bool,
    /// `true` when `GetClipCursor` confines the cursor to a region strictly smaller than the
    /// monitor/virtual desktop and matching the foreground window (classic windowed game capture).
    pub cursor_clipped_to_fg: bool,
    pub cursor_pos: (f32, f32),
    /// Bounding box `(min_x, min_y, max_x, max_y)` of `GetCursorPos` observed since previous poll.
    pub poll_cursor_bounds: (f32, f32, f32, f32),
    /// Accumulated relative raw mouse movement (`|dx| + |dy|`) since previous poll.
    pub raw_mouse_travel: f32,
    /// Net signed relative raw mouse displacement `(sum_dx, sum_dy)` since previous poll.
    pub raw_mouse_delta: (f32, f32),
    pub dpi_scale: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresenceDecision {
    /// Whether the cat should retreat / stay off-screen.
    pub should_be_away: bool,
    /// Whether a fullscreen app is currently active on the cursor's monitor.
    /// Used to keep the OS cursor intact if the cat returns inside a fullscreen menu/video.
    pub in_fullscreen: bool,
}

#[derive(Debug, Clone, Copy)]
struct MotionBucket {
    t_ms: f64,
    raw: f32,
    raw_dx: f32,
    raw_dy: f32,
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    fg_hwnd: isize,
}

pub struct PresencePolicy {
    buckets: Vec<MotionBucket>,
    // Center-locked cursor game latch (raw motion pinned near window center via SetCursorPos)
    center_locked: bool,
    lock_pos: (f32, f32),
    lock_fg: isize,
    prev_cursor_hidden: bool,
    // Non-fullscreen cursor-hidden capture latch (guards against "Hide pointer while typing")
    windowed_hidden_capture: bool,
    hidden_raw_accum: f32,
    hidden_fg: isize,
    // Fullscreen & recovery latches
    was_fullscreen: bool,
    fs_fg: isize,
    saw_cursor_captured_in_fs: bool,
    fs_capture_since_ms: Option<f64>,
    fs_away: bool,
    windowed_away: bool,
    fs_recover_since_ms: Option<f64>,
    fs_exit_since_ms: Option<f64>,
    win_recover_since_ms: Option<f64>,
}

impl Default for PresencePolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl PresencePolicy {
    pub fn new() -> Self {
        Self {
            buckets: Vec::with_capacity(MOTION_BUCKETS),
            center_locked: false,
            lock_pos: (0.0, 0.0),
            lock_fg: 0,
            prev_cursor_hidden: false,
            windowed_hidden_capture: false,
            hidden_raw_accum: 0.0,
            hidden_fg: 0,
            was_fullscreen: false,
            fs_fg: 0,
            saw_cursor_captured_in_fs: false,
            fs_capture_since_ms: None,
            fs_away: false,
            windowed_away: false,
            fs_recover_since_ms: None,
            fs_exit_since_ms: None,
            win_recover_since_ms: None,
        }
    }

    pub fn reset(&mut self) {
        self.buckets.clear();
        self.center_locked = false;
        self.lock_fg = 0;
        self.prev_cursor_hidden = false;
        self.windowed_hidden_capture = false;
        self.hidden_raw_accum = 0.0;
        self.hidden_fg = 0;
        self.was_fullscreen = false;
        self.fs_fg = 0;
        self.saw_cursor_captured_in_fs = false;
        self.fs_capture_since_ms = None;
        self.fs_away = false;
        self.windowed_away = false;
        self.fs_recover_since_ms = None;
        self.fs_exit_since_ms = None;
        self.win_recover_since_ms = None;
    }

    pub fn update(&mut self, snap: PresenceSnapshot, now_ms: f64) -> PresenceDecision {
        if !snap.enabled {
            self.reset();
            return PresenceDecision {
                should_be_away: false,
                in_fullscreen: false,
            };
        }

        let dpi = snap.dpi_scale.clamp(0.75, 4.0);
        let (cx, cy) = snap.cursor_pos;
        let (bmin_x, bmin_y, bmax_x, bmax_y) = snap.poll_cursor_bounds;

        let poll_min_x = bmin_x.min(cx);
        let poll_min_y = bmin_y.min(cy);
        let poll_max_x = bmax_x.max(cx);
        let poll_max_y = bmax_y.max(cy);

        // Maintain ~220ms sliding window of raw travel / signed delta vs actual GetCursorPos span
        self.buckets
            .retain(|b| now_ms - b.t_ms <= MOTION_WINDOW_MS && b.fg_hwnd == snap.fg_hwnd);
        if self.buckets.len() >= MOTION_BUCKETS {
            self.buckets.remove(0);
        }
        self.buckets.push(MotionBucket {
            t_ms: now_ms,
            raw: snap.raw_mouse_travel.max(0.0),
            raw_dx: snap.raw_mouse_delta.0,
            raw_dy: snap.raw_mouse_delta.1,
            min_x: poll_min_x,
            min_y: poll_min_y,
            max_x: poll_max_x,
            max_y: poll_max_y,
            fg_hwnd: snap.fg_hwnd,
        });

        let mut raw_win = 0.0f32;
        let mut raw_sum_dx = 0.0f32;
        let mut raw_sum_dy = 0.0f32;
        let mut w_min_x = f32::INFINITY;
        let mut w_min_y = f32::INFINITY;
        let mut w_max_x = f32::NEG_INFINITY;
        let mut w_max_y = f32::NEG_INFINITY;
        for b in &self.buckets {
            raw_win += b.raw;
            raw_sum_dx += b.raw_dx;
            raw_sum_dy += b.raw_dy;
            w_min_x = w_min_x.min(b.min_x);
            w_min_y = w_min_y.min(b.min_y);
            w_max_x = w_max_x.max(b.max_x);
            w_max_y = w_max_y.max(b.max_y);
        }
        let raw_net = raw_sum_dx.hypot(raw_sum_dy);
        let pos_span = if w_min_x <= w_max_x && w_min_y <= w_max_y {
            (w_max_x - w_min_x).hypot(w_max_y - w_min_y)
        } else {
            0.0
        };

        // 1. Center-locked cursor detection (raw motion pinned near fg center via SetCursorPos,
        //    covering both strict pin and 60Hz/144Hz per-frame warp-back; tiny ClipCursor is
        //    already tracked statelessly via `snap.cursor_clipped_tiny`)
        let in_safe_interior = snap
            .monitor_rect
            .contains_with_margin(cx, cy, 24.0 * dpi);
        let (fg_cx, fg_cy) = snap.fg_rect.center();
        let fg_w = snap.fg_rect.width() as f32;
        let fg_h = snap.fg_rect.height() as f32;
        let tol_x = (48.0 * dpi).max(fg_w * 0.08);
        let tol_y = (48.0 * dpi).max(fg_h * 0.08);
        let near_fg_center = fg_w >= 200.0
            && fg_h >= 150.0
            && (cx - fg_cx).abs() <= tol_x
            && (cy - fg_cy).abs() <= tol_y;

        let cursor_just_reappeared = self.prev_cursor_hidden && !snap.cursor_hidden;
        self.prev_cursor_hidden = snap.cursor_hidden;

        let strict_pin = raw_win >= 36.0 * dpi && pos_span <= 8.0 * dpi;
        let frame_warp_pin =
            raw_net >= 64.0 * dpi && pos_span <= 44.0 * dpi && pos_span <= raw_net * 0.25;

        if cursor_just_reappeared {
            self.center_locked = false;
            self.buckets.clear();
        } else if self.center_locked {
            if snap.fg_hwnd != self.lock_fg {
                self.center_locked = false;
                self.buckets.clear();
            } else {
                let dist_cur = (cx - self.lock_pos.0).hypot(cy - self.lock_pos.1);
                if dist_cur > 22.0 * dpi {
                    let near_x = self.lock_pos.0.clamp(poll_min_x, poll_max_x);
                    let near_y = self.lock_pos.1.clamp(poll_min_y, poll_max_y);
                    let min_dist_to_lock =
                        (near_x - self.lock_pos.0).hypot(near_y - self.lock_pos.1);
                    let snapped_back_this_poll = snap.raw_mouse_travel > 0.0
                        && min_dist_to_lock <= 10.0 * dpi
                        && dist_cur <= 72.0 * dpi;
                    if !snapped_back_this_poll {
                        self.center_locked = false;
                        self.buckets.clear();
                    }
                }
            }
        } else if !snap.cursor_clipped_tiny
            && snap.raw_mouse_travel > 0.0
            && in_safe_interior
            && near_fg_center
            && (strict_pin || frame_warp_pin)
        {
            self.center_locked = true;
            self.lock_pos = if strict_pin {
                (cx, cy)
            } else {
                // Anchor to the point in this poll's cursor box closest to fg center (the warp target)
                (
                    fg_cx.clamp(poll_min_x, poll_max_x),
                    fg_cy.clamp(poll_min_y, poll_max_y),
                )
            };
            self.lock_fg = snap.fg_hwnd;
        }

        // 2. Windowed hidden-cursor capture (distinguishes windowed games from "Hide pointer while typing")
        if !snap.cursor_hidden {
            self.windowed_hidden_capture = false;
            self.hidden_raw_accum = 0.0;
            self.hidden_fg = 0;
        } else if snap.fullscreen_window || snap.d3d_exclusive {
            self.hidden_fg = snap.fg_hwnd;
            if self.saw_cursor_captured_in_fs || snap.d3d_exclusive || snap.cursor_clipped_to_fg {
                self.windowed_hidden_capture = true;
            }
        } else {
            if self.hidden_fg != snap.fg_hwnd {
                self.hidden_fg = snap.fg_hwnd;
                self.hidden_raw_accum = 0.0;
                self.windowed_hidden_capture = false;
            }
            if snap.cursor_clipped_to_fg
                || (self.was_fullscreen
                    && self.fs_fg == snap.fg_hwnd
                    && (self.saw_cursor_captured_in_fs || self.fs_capture_since_ms.is_some()))
            {
                self.windowed_hidden_capture = true;
            } else {
                self.hidden_raw_accum += snap.raw_mouse_travel.max(0.0);
                if self.hidden_raw_accum >= 18.0 * dpi {
                    self.windowed_hidden_capture = true;
                }
            }
        }

        // 3. Combined pointer suppression signal
        let cursor_captured = if snap.d3d_exclusive {
            true
        } else if snap.fullscreen_window {
            snap.cursor_hidden || snap.cursor_clipped_tiny || self.center_locked
        } else {
            snap.cursor_clipped_tiny || self.center_locked || self.windowed_hidden_capture
        };

        // 4. Legacy D3D exclusive fullscreen always keeps cat off-screen until exited
        if snap.d3d_exclusive {
            self.was_fullscreen = true;
            self.fs_fg = snap.fg_hwnd;
            self.saw_cursor_captured_in_fs = true;
            self.fs_capture_since_ms = Some(now_ms);
            self.fs_away = true;
            self.fs_recover_since_ms = None;
            self.fs_exit_since_ms = None;
            self.win_recover_since_ms = None;
            return PresenceDecision {
                should_be_away: true,
                in_fullscreen: true,
            };
        }

        // 5. Fullscreen window state machine + pointer recovery
        if snap.fullscreen_window {
            self.fs_exit_since_ms = None;
            self.win_recover_since_ms = None;
            self.windowed_away = false;

            if !self.was_fullscreen || snap.fg_hwnd != self.fs_fg {
                // Fresh fullscreen entry (or switched directly to another fullscreen app):
                // retreat immediately along a random route.
                self.was_fullscreen = true;
                self.fs_fg = snap.fg_hwnd;
                self.saw_cursor_captured_in_fs = false;
                self.fs_capture_since_ms = if cursor_captured { Some(now_ms) } else { None };
                self.fs_away = true;
                self.fs_recover_since_ms = None;
            } else if cursor_captured {
                // Cursor disappeared / locked to center inside fullscreen (video auto-hide or gameplay)
                let since = *self.fs_capture_since_ms.get_or_insert(now_ms);
                if now_ms - since >= FS_CAPTURE_LATCH_MS {
                    self.saw_cursor_captured_in_fs = true;
                }
                self.fs_away = true;
                self.fs_recover_since_ms = None;
            } else {
                if let Some(since) = self.fs_capture_since_ms.take() {
                    if now_ms - since >= FS_CAPTURE_LATCH_MS {
                        self.saw_cursor_captured_in_fs = true;
                    }
                }
                if self.saw_cursor_captured_in_fs {
                    // Pointer recovered inside fullscreen (game pause/Alt/menu or moving mouse in fullscreen video)
                    if self.fs_away {
                        let since = *self.fs_recover_since_ms.get_or_insert(now_ms);
                        if now_ms - since >= CURSOR_RECOVER_DEBOUNCE_MS {
                            self.fs_away = false;
                        }
                    }
                } else {
                    // Fullscreen active and cursor has never been stably captured yet (initial 2s of video,
                    // 1-frame loading flicker, or cursor-always-visible fullscreen game): remain off-screen.
                    self.fs_away = true;
                    self.fs_recover_since_ms = None;
                }
            }

            return PresenceDecision {
                should_be_away: self.fs_away,
                in_fullscreen: true,
            };
        }

        // 6. Not fullscreen (exited fullscreen / Alt+Tabbed / normal desktop / windowed game)
        self.fs_recover_since_ms = None;

        if self.was_fullscreen {
            if cursor_captured {
                // Switched from fullscreen to windowed while still capturing cursor (e.g. Alt+Enter)
                self.was_fullscreen = false;
                self.saw_cursor_captured_in_fs = false;
                self.fs_capture_since_ms = None;
                self.fs_away = false;
                self.fs_exit_since_ms = None;
                self.windowed_away = true;
                self.win_recover_since_ms = None;
                return PresenceDecision {
                    should_be_away: true,
                    in_fullscreen: false,
                };
            }
            if self.fs_away {
                let since = *self.fs_exit_since_ms.get_or_insert(now_ms);
                if now_ms - since < FULLSCREEN_EXIT_DEBOUNCE_MS {
                    return PresenceDecision {
                        should_be_away: true,
                        in_fullscreen: false,
                    };
                }
            }
            self.was_fullscreen = false;
            self.saw_cursor_captured_in_fs = false;
            self.fs_capture_since_ms = None;
            self.fs_away = false;
            self.fs_exit_since_ms = None;
        }

        // Non-fullscreen: handle windowed centered-cursor / pointer-lock games
        if cursor_captured {
            self.windowed_away = true;
            self.win_recover_since_ms = None;
        } else if self.windowed_away {
            let since = *self.win_recover_since_ms.get_or_insert(now_ms);
            if now_ms - since >= WINDOWED_RECOVER_DEBOUNCE_MS {
                self.windowed_away = false;
                self.win_recover_since_ms = None;
            }
        } else {
            self.win_recover_since_ms = None;
        }

        PresenceDecision {
            should_be_away: self.windowed_away,
            in_fullscreen: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON_4K: ScreenRect = ScreenRect::new(0, 0, 3840, 2160);
    const WORK_4K: ScreenRect = ScreenRect::new(0, 0, 3840, 2097);

    fn base_snap() -> PresenceSnapshot {
        PresenceSnapshot {
            enabled: true,
            d3d_exclusive: false,
            fullscreen_window: false,
            fg_hwnd: 100,
            fg_rect: WORK_4K,
            monitor_rect: MON_4K,
            cursor_hidden: false,
            cursor_clipped_tiny: false,
            cursor_clipped_to_fg: false,
            cursor_pos: (1920.0, 1080.0),
            poll_cursor_bounds: (1920.0, 1080.0, 1920.0, 1080.0),
            raw_mouse_travel: 0.0,
            raw_mouse_delta: (0.0, 0.0),
            dpi_scale: 1.5,
        }
    }

    #[test]
    fn fullscreen_window_classifier_handles_video_games_maximized_autohide_and_multimonitor() {
        // 1. Chrome/Bilibili fullscreen video (borderless covering 4K monitor, taskbar visible)
        assert!(is_window_fullscreen(&FullscreenCandidate {
            win_rect: MON_4K,
            monitor_rect: MON_4K,
            work_rect: WORK_4K,
            has_caption_or_thickframe: false,
            is_uwp_frame: false,
            is_shell_or_self: false,
            is_visible_uncloaked: true,
            cursor_on_same_monitor: true,
            quns_busy: true,
        }));

        // 2. Normal maximized Chrome/VS Code with visible taskbar (DWM rect matches work area)
        assert!(!is_window_fullscreen(&FullscreenCandidate {
            win_rect: WORK_4K,
            monitor_rect: MON_4K,
            work_rect: WORK_4K,
            has_caption_or_thickframe: true,
            is_uwp_frame: false,
            is_shell_or_self: false,
            is_visible_uncloaked: true,
            cursor_on_same_monitor: true,
            quns_busy: false,
        }));

        // 3. Normal maximized window on auto-hide taskbar or secondary monitor without taskbar
        assert!(!is_window_fullscreen(&FullscreenCandidate {
            win_rect: MON_4K,
            monitor_rect: MON_4K,
            work_rect: MON_4K,
            has_caption_or_thickframe: true,
            is_uwp_frame: false,
            is_shell_or_self: false,
            is_visible_uncloaked: true,
            cursor_on_same_monitor: true,
            quns_busy: false,
        }));

        // 4. Borderless fullscreen game or Chrome fullscreen on taskbarless/auto-hide monitor
        assert!(is_window_fullscreen(&FullscreenCandidate {
            win_rect: MON_4K,
            monitor_rect: MON_4K,
            work_rect: MON_4K,
            has_caption_or_thickframe: false,
            is_uwp_frame: false,
            is_shell_or_self: false,
            is_visible_uncloaked: true,
            cursor_on_same_monitor: true,
            quns_busy: false,
        }));

        // 5. UWP ApplicationFrameWindow fullscreen on auto-hide monitor (QUNS_BUSY set)
        assert!(is_window_fullscreen(&FullscreenCandidate {
            win_rect: MON_4K,
            monitor_rect: MON_4K,
            work_rect: MON_4K,
            has_caption_or_thickframe: true,
            is_uwp_frame: true,
            is_shell_or_self: false,
            is_visible_uncloaked: true,
            cursor_on_same_monitor: true,
            quns_busy: true,
        }));

        // 6. Desktop shell (Progman/WorkerW) covering monitor must NEVER trigger
        assert!(!is_window_fullscreen(&FullscreenCandidate {
            win_rect: MON_4K,
            monitor_rect: MON_4K,
            work_rect: WORK_4K,
            has_caption_or_thickframe: false,
            is_uwp_frame: false,
            is_shell_or_self: true,
            is_visible_uncloaked: true,
            cursor_on_same_monitor: true,
            quns_busy: true,
        }));

        // 7. Dual-monitor: fullscreen video on Monitor 1 while cursor is on Monitor 2
        assert!(!is_window_fullscreen(&FullscreenCandidate {
            win_rect: MON_4K,
            monitor_rect: MON_4K,
            work_rect: WORK_4K,
            has_caption_or_thickframe: false,
            is_uwp_frame: false,
            is_shell_or_self: false,
            is_visible_uncloaked: true,
            cursor_on_same_monitor: false,
            quns_busy: true,
        }));
    }

    #[test]
    fn fullscreen_video_retreats_immediately_and_returns_on_pointer_recovery_or_exit() {
        let mut p = PresencePolicy::new();

        // Normal desktop
        assert!(!p.update(base_snap(), 0.0).should_be_away);

        // User clicks fullscreen on Bilibili/YouTube (cursor still visible for first ~2s)
        let mut s = base_snap();
        s.fullscreen_window = true;
        s.fg_rect = MON_4K;
        s.cursor_hidden = false;
        assert!(p.update(s, 100.0).should_be_away);
        // Moving mouse during initial 2s before video auto-hides cursor does NOT bounce cat back
        assert!(p.update(s, 800.0).should_be_away);

        // Video player auto-hides cursor -> latched
        s.cursor_hidden = true;
        assert!(p.update(s, 2500.0).should_be_away);

        // User moves mouse in fullscreen video -> cursor recovers
        s.cursor_hidden = false;
        assert!(p.update(s, 5000.0).should_be_away, "debounced on first frame");
        assert!(p.update(s, 5150.0).should_be_away, "still within 220ms debounce");
        let dec = p.update(s, 5260.0);
        assert!(!dec.should_be_away, "cat should return once pointer stably recovers");
        assert!(dec.in_fullscreen);

        // User stops moving mouse -> video hides cursor again -> cat retreats again immediately
        s.cursor_hidden = true;
        assert!(p.update(s, 8000.0).should_be_away);

        // User exits fullscreen (Esc/F) -> returns after short exit debounce
        s.fullscreen_window = false;
        s.cursor_hidden = false;
        s.fg_rect = WORK_4K;
        assert!(p.update(s, 9000.0).should_be_away);
        let dec = p.update(s, 9180.0);
        assert!(!dec.should_be_away);
        assert!(!dec.in_fullscreen);
    }

    #[test]
    fn centered_cursor_game_fullscreen_and_windowed_both_retreat_and_recover() {
        let mut p = PresencePolicy::new();

        // Scenario A: Windowed game that pins cursor to center via SetCursorPos without hiding CURSOR_SHOWING
        let mut s = base_snap();
        s.fg_hwnd = 777;
        s.fg_rect = ScreenRect::new(400, 200, 2400, 1400); // center = (1400, 800)
        s.cursor_pos = (1400.0, 800.0);
        s.poll_cursor_bounds = (1399.0, 799.0, 1401.0, 801.0);
        s.raw_mouse_travel = 30.0;
        assert!(!p.update(s, 100.0).should_be_away);
        s.raw_mouse_travel = 35.0; // 65 >= 36*1.5 = 54
        assert!(
            p.update(s, 160.0).should_be_away,
            "raw motion pinned near window center must trigger retreat"
        );

        // Player pauses moving camera (raw=0, cursor still at center) -> stays away!
        s.raw_mouse_travel = 0.0;
        assert!(p.update(s, 1000.0).should_be_away);
        assert!(p.update(s, 2000.0).should_be_away);

        // Player presses Esc and moves mouse away from center -> pointer recovers!
        s.cursor_pos = (1520.0, 860.0);
        s.poll_cursor_bounds = (1400.0, 800.0, 1520.0, 860.0);
        assert!(p.update(s, 2100.0).should_be_away, "debounced");
        assert!(
            !p.update(s, 2320.0).should_be_away,
            "freeing cursor from center must bring cat back"
        );

        // Scenario B: Fullscreen game with tiny ClipCursor (1x1 at center) + in-game Esc menu
        let mut g = base_snap();
        g.fg_hwnd = 888;
        g.fullscreen_window = true;
        g.fg_rect = MON_4K;
        g.cursor_clipped_tiny = true;
        assert!(p.update(g, 3000.0).should_be_away);

        // Open in-game pause menu: still fullscreen, clip released, EVEN BEFORE moving mouse away from center!
        g.cursor_clipped_tiny = false;
        g.cursor_pos = (1920.0, 1080.0);
        g.poll_cursor_bounds = (1920.0, 1080.0, 1920.0, 1080.0);
        assert!(p.update(g, 3500.0).should_be_away);
        assert!(
            !p.update(g, 3760.0).should_be_away,
            "releasing tiny ClipCursor must recover pointer even before user moves mouse"
        );

        // Close pause menu -> clipped again -> retreats immediately
        g.cursor_clipped_tiny = true;
        g.cursor_pos = (1920.0, 1080.0);
        assert!(p.update(g, 4000.0).should_be_away);

        // Scenario C: Game uses BOTH ShowCursor(FALSE) AND SetCursorPos(center), then presses Esc
        // without moving mouse -> cursor_hidden flips true->false and must recover cleanly!
        let mut h = base_snap();
        h.fg_hwnd = 999;
        h.fullscreen_window = true;
        h.fg_rect = MON_4K;
        h.cursor_hidden = true;
        h.cursor_pos = (1920.0, 1080.0);
        h.poll_cursor_bounds = (1920.0, 1080.0, 1920.0, 1080.0);
        h.raw_mouse_travel = 80.0;
        assert!(p.update(h, 5000.0).should_be_away);

        h.cursor_hidden = false;
        h.raw_mouse_travel = 0.0;
        assert!(p.update(h, 5200.0).should_be_away);
        assert!(
            !p.update(h, 5460.0).should_be_away,
            "ShowCursor(TRUE) on Esc must release center_locked even before moving mouse"
        );
    }

    #[test]
    fn desktop_typing_edge_bumps_and_mouse_shakes_never_falsely_retreat() {
        let mut p = PresencePolicy::new();

        // 1. Windows "Hide pointer while typing" on normal desktop (cursor_hidden=true, raw=0)
        let mut s = base_snap();
        s.cursor_hidden = true;
        s.raw_mouse_travel = 0.0;
        for i in 0..20 {
            assert!(
                !p.update(s, i as f64 * 100.0).should_be_away,
                "Hide pointer while typing must never trigger retreat"
            );
        }

        // 2. Pushing mouse against monitor left edge (raw > 0, pos pinned at x=0)
        let mut e = base_snap();
        e.cursor_pos = (0.0, 1080.0);
        e.poll_cursor_bounds = (0.0, 1080.0, 0.0, 1080.0);
        e.raw_mouse_travel = 120.0;
        for i in 0..10 {
            assert!(
                !p.update(e, 3000.0 + i as f64 * 60.0).should_be_away,
                "screen-edge bump must never fake center-lock"
            );
        }

        // 3. Rapid desktop mouse shake at screen center (high raw AND large cursor pos span)
        let mut sh = base_snap();
        sh.cursor_pos = (1920.0, 1080.0);
        sh.poll_cursor_bounds = (1860.0, 1070.0, 1980.0, 1090.0);
        sh.raw_mouse_travel = 150.0;
        for i in 0..10 {
            assert!(
                !p.update(sh, 5000.0 + i as f64 * 60.0).should_be_away,
                "desktop mouse shake must never fake center-lock"
            );
        }
    }

    #[test]
    fn cursor_always_on_fullscreen_game_stays_hidden_until_exit() {
        let mut p = PresencePolicy::new();
        let mut s = base_snap();
        s.fullscreen_window = true;
        s.fg_rect = MON_4K;
        s.cursor_hidden = false;
        s.cursor_clipped_tiny = false;

        // Cursor never hides in e.g. League of Legends -> stays away whole game
        for i in 0..40 {
            assert!(p.update(s, i as f64 * 100.0).should_be_away);
        }

        // Alt+Tab out -> returns cleanly
        s.fullscreen_window = false;
        s.fg_hwnd = 200;
        assert!(p.update(s, 5000.0).should_be_away);
        assert!(!p.update(s, 5180.0).should_be_away);
    }

    #[test]
    fn disabling_feature_cancels_away_immediately() {
        let mut p = PresencePolicy::new();
        let mut s = base_snap();
        s.fullscreen_window = true;
        s.cursor_hidden = true;
        assert!(p.update(s, 100.0).should_be_away);

        s.enabled = false;
        assert!(!p.update(s, 120.0).should_be_away);
    }

    #[test]
    fn frame_warp_center_lock_window_clip_alt_enter_and_loading_flicker_edge_cases() {
        // 1. 60Hz SetCursorPos(center) game where GetCursorPos catches 25..38px mid-frame offsets
        let mut p = PresencePolicy::new();
        let mut s = base_snap();
        s.fg_hwnd = 500;
        s.fg_rect = ScreenRect::new(400, 200, 2400, 1400); // center (1400, 800)
        // Player pans camera right steadily; game resets to center every 16ms so bounds=[1400, 1432]
        s.cursor_pos = (1428.0, 804.0);
        s.poll_cursor_bounds = (1400.0, 798.0, 1432.0, 806.0);
        s.raw_mouse_travel = 90.0;
        s.raw_mouse_delta = (90.0, 4.0);
        assert!(!p.update(s, 100.0).should_be_away);
        assert!(
            p.update(s, 160.0).should_be_away,
            "60Hz SetCursorPos center-warp with mid-frame offset must trigger retreat"
        );

        // Fast camera flick momentarily puts GetCursorPos 42px off-center (>22*1.5=33px) while
        // still snapping back to center within the 60ms poll -> MUST STAY LOCKED!
        s.cursor_pos = (1442.0, 802.0);
        s.poll_cursor_bounds = (1400.0, 799.0, 1442.0, 804.0);
        s.raw_mouse_travel = 140.0;
        s.raw_mouse_delta = (140.0, 2.0);
        assert!(
            p.update(s, 220.0).should_be_away,
            "mid-frame flick that snapped back to lock_pos must not release center_locked"
        );
        assert!(p.update(s, 280.0).should_be_away);

        // Now player presses Esc and cursor moves freely away without snapping back to center
        s.cursor_pos = (1460.0, 820.0);
        s.poll_cursor_bounds = (1440.0, 815.0, 1460.0, 820.0);
        s.raw_mouse_travel = 25.0;
        s.raw_mouse_delta = (20.0, 5.0);
        assert!(p.update(s, 340.0).should_be_away, "debounced on first free poll");
        assert!(
            !p.update(s, 540.0).should_be_away,
            "leaving center without snap-back must recover pointer cleanly"
        );

        // 2. Windowed game with ShowCursor(FALSE) + ClipCursor(window_rect) retreats even at raw=0
        let mut p2 = PresencePolicy::new();
        let mut w = base_snap();
        w.fg_hwnd = 600;
        w.cursor_hidden = true;
        w.cursor_clipped_to_fg = true;
        w.raw_mouse_travel = 0.0;
        assert!(
            p2.update(w, 100.0).should_be_away,
            "windowed cursor_hidden + clipped to fg must retreat immediately without waiting for motion"
        );

        // 3. Alt+Enter from fullscreen captured game to windowed while cursor remains hidden -> stays away!
        let mut p3 = PresencePolicy::new();
        let mut g = base_snap();
        g.fg_hwnd = 700;
        g.fullscreen_window = true;
        g.fg_rect = MON_4K;
        g.cursor_hidden = true;
        assert!(p3.update(g, 100.0).should_be_away);
        assert!(p3.update(g, 300.0).should_be_away); // > 150ms -> latched
        // Switch fullscreen -> windowed while cursor stays hidden & still
        g.fullscreen_window = false;
        g.fg_rect = ScreenRect::new(200, 100, 2120, 1180);
        assert!(p3.update(g, 360.0).should_be_away);
        assert!(
            p3.update(g, 700.0).should_be_away,
            "Alt+Enter to windowed while cursor remains hidden must NOT bounce cat back"
        );
        // Opening menu in windowed mode unhides cursor -> recovers!
        g.cursor_hidden = false;
        assert!(p3.update(g, 760.0).should_be_away);
        assert!(!p3.update(g, 980.0).should_be_away);

        // 4. Single 60ms loading-screen cursor_hidden flicker inside a cursor-always-on fullscreen game
        //    must NOT latch saw_cursor_captured_in_fs and falsely bring cat back!
        let mut p4 = PresencePolicy::new();
        let mut m = base_snap();
        m.fg_hwnd = 800;
        m.fullscreen_window = true;
        m.fg_rect = MON_4K;
        m.cursor_hidden = false;
        assert!(p4.update(m, 100.0).should_be_away);
        // 60ms loading glitch hides cursor briefly
        m.cursor_hidden = true;
        assert!(p4.update(m, 160.0).should_be_away);
        m.cursor_hidden = false;
        assert!(p4.update(m, 220.0).should_be_away);
        assert!(
            p4.update(m, 600.0).should_be_away,
            "brief 60ms flicker must not latch recovery inside cursor-always-on fullscreen game"
        );
        assert!(p4.update(m, 2000.0).should_be_away);

        // 5. DPI-rounded fullscreen window (2px inset on 150% DPI) still classifies as fullscreen
        assert!(is_window_fullscreen(&FullscreenCandidate {
            win_rect: ScreenRect::new(1, 1, 3838, 2158),
            monitor_rect: MON_4K,
            work_rect: WORK_4K,
            has_caption_or_thickframe: false,
            is_uwp_frame: false,
            is_shell_or_self: false,
            is_visible_uncloaked: true,
            cursor_on_same_monitor: true,
            quns_busy: true,
        }));
    }
}
