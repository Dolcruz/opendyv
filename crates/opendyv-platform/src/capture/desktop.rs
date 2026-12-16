use super::*;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Gap {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

#[derive(Default)]
struct LensState {
    target: Option<(i32, i32)>,
    visible: bool,
}

/// One session's requested detail. Coordinates are signed Windows desktop pixels.
#[derive(Clone)]
pub struct ReadingLens {
    gap: Gap,
    state: Arc<Mutex<LensState>>,
}

impl ReadingLens {
    pub fn for_layout(layout: &DisplayDiscovery, fps: u32) -> Result<Option<Self>, PlatformError> {
        let b = layout.desktop_bounds()?;
        let (w, h) = dimensions_at_level(b.width, b.height, 0, fps, VideoLevel::Desktop)?;
        let mut gaps = Vec::new();
        for d in &layout.displays {
            let left = d.x.abs_diff(b.x);
            let top = d.y.abs_diff(b.y);
            let mut above = 0;
            let mut below = b.height;
            for other in &layout.displays {
                let x = other.x.abs_diff(b.x);
                if x >= left + d.width || x + other.width <= left {
                    continue;
                }
                let y = other.y.abs_diff(b.y);
                if y + other.height <= top {
                    above = above.max(y + other.height);
                }
                if y >= top + d.height {
                    below = below.min(y);
                }
            }
            for (start, end) in [(above, top), (top + d.height, below)] {
                let x = edge(left, b.width, w);
                let y = edge(start, b.height, h);
                let width = edge(left + d.width, b.width, w) - x;
                let height = edge(end, b.height, h) - y;
                if width / 2 > 0 && height / 2 > 0 {
                    gaps.push(Gap { x, y, w: width, h: height });
                }
            }
        }
        Ok(gaps.into_iter().max_by_key(|g| g.w * g.h).map(|gap| Self { gap, state: Arc::default() }))
    }

    pub fn context(&self) -> String {
        let Gap { x, y, w, h } = self.gap;
        format!(
            "The shared desktop has a reading magnifier. When text is small or unclear, move the pointer over it with an absolute move, then inspect. Read the enlarged copy in the unused gap at video x={x}, y={y}, width={w}, height={h}. It is read-only. Use only the original desktop for interaction. Your next action dismisses the copy. Do not use keyboard zoom."
        )
    }

    pub(crate) fn aim(&self, target: Option<(i32, i32)>) {
        *self.state.lock().unwrap() = LensState { target, visible: false };
    }

    pub(crate) fn inspect(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        state.visible = state.target.is_some();
        state.visible
    }

    fn focus(&self) -> Option<(i32, i32)> {
        let state = self.state.lock().unwrap();
        state.target.filter(|_| state.visible)
    }
}

impl Gap {
    fn clear(self, canvas: &mut [u8], stride: usize) {
        for row in self.y..self.y + self.h {
            let offset = (row * stride + self.x) * 4;
            canvas[offset..offset + self.w * 4].fill(0);
        }
    }

    // Sample native monitor pixels before the overview downscale. Only the empty gap changes.
    fn paint(self, canvas: &mut [u8], stride: usize, frame: &CapturedFrame, x: usize, y: usize) {
        let w = (self.w / 2).min(frame.width);
        let h = (self.h / 2).min(frame.height);
        let left = x.saturating_sub(w / 2).min(frame.width - w);
        let top = y.saturating_sub(h / 2).min(frame.height - h);
        for row in 0..h {
            let src = ((row + top) * frame.width + left) * 4;
            let dst = ((self.y + row * 2) * stride + self.x) * 4;
            for (pixel, pair) in
                frame.rgba[src..src + w * 4].chunks_exact(4).zip(canvas[dst..dst + w * 8].chunks_exact_mut(8))
            {
                pair[..4].copy_from_slice(pixel);
                pair[4..].copy_from_slice(pixel);
            }
            canvas.copy_within(dst..dst + w * 8, dst + stride * 4);
        }
    }
}

struct Tile {
    backend: Box<dyn CaptureBackend>,
    output: DisplayInfo,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

struct Desktop {
    layout: DisplayDiscovery,
    tiles: Vec<Tile>,
    canvas: Vec<u8>,
    width: usize,
    height: usize,
    initialized: bool,
    lens: Option<ReadingLens>,
    shown: Option<(i32, i32)>,
}

fn edge(offset: u32, extent: u32, encoded: usize) -> usize {
    ((u64::from(offset) * encoded as u64 + u64::from(extent) / 2) / u64::from(extent)) as usize
}

impl H264ScreenCapturer {
    pub fn open_desktop(
        layout: DisplayDiscovery,
        fps: u32,
        cancel: Option<&AtomicBool>,
    ) -> Result<Self, PlatformError> {
        Self::open_desktop_with_lens(layout, fps, cancel, None)
    }

    pub fn open_desktop_with_lens(
        layout: DisplayDiscovery,
        fps: u32,
        cancel: Option<&AtomicBool>,
        lens: Option<ReadingLens>,
    ) -> Result<Self, PlatformError> {
        let display = layout.desktop_bounds()?;
        if let Some(lens) = &lens
            && ReadingLens::for_layout(&layout, fps)?.map(|v| v.gap) != Some(lens.gap)
        {
            return Err(PlatformError::Capture("Monitor layout changed before magnification".into()));
        }
        layout.check_desktop(&crate::list_displays_detailed()?)?;
        let (width, height) = dimensions_at_level(display.width, display.height, 0, fps, VideoLevel::Desktop)?;
        let mut tiles = Vec::new();
        for output in &layout.displays {
            let opened = open_platform_backend_cancellable(&CaptureTarget::Display(output.clone()), cancel)?;
            if opened.display != *output {
                return Err(PlatformError::Capture("Monitor changed before capture".into()));
            }
            let left = output.x.abs_diff(display.x);
            let top = output.y.abs_diff(display.y);
            let x = edge(left, display.width, width);
            let y = edge(top, display.height, height);
            let w = edge(left + output.width, display.width, width) - x;
            let h = edge(top + output.height, display.height, height) - y;
            if w == 0 || h == 0 {
                return Err(PlatformError::Capture("Monitor too small for desktop stream".into()));
            }
            tiles.push(Tile { backend: opened.backend, output: output.clone(), x, y, w, h });
        }
        let coordinate_space = layout.coordinate_space;
        let backend = Box::new(Desktop {
            layout,
            tiles,
            width,
            height,
            canvas: vec![0; width * height * 4],
            initialized: false,
            lens,
            shown: None,
        });
        Self::from_opened_at_level(
            OpenedBackend { backend, display, coordinate_space, initial_source_size: (width as u32, height as u32) },
            0,
            fps,
            VideoLevel::Desktop,
        )
    }
}

impl CaptureBackend for Desktop {
    fn backend_name(&self) -> &'static str {
        "windows-desktop"
    }
    fn stop(&mut self) {
        for tile in &mut self.tiles {
            tile.backend.stop();
        }
    }
    fn capture_rgba(&mut self, cancel: Option<&AtomicBool>) -> Result<CapturedFrame, PlatformError> {
        self.initialized = false;
        self.capture_if_changed(cancel)?.ok_or_else(|| PlatformError::Capture("Missing initial desktop frame".into()))
    }

    fn capture_if_changed(&mut self, cancel: Option<&AtomicBool>) -> Result<Option<CapturedFrame>, PlatformError> {
        self.layout.check_desktop(&crate::list_displays_detailed()?)?;
        let focus = self.lens.as_ref().and_then(ReadingLens::focus);
        let switched = focus != self.shown;
        if switched && let Some(lens) = &self.lens {
            lens.gap.clear(&mut self.canvas, self.width);
        }
        let mut changed = switched;
        for t in &mut self.tiles {
            if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
                return Err(PlatformError::Capture("Capture cancelled".into()));
            }
            let local = focus.and_then(|(x, y)| {
                let x = x.checked_sub(t.output.x)? as usize;
                let y = y.checked_sub(t.output.y)? as usize;
                (x < t.output.width as usize && y < t.output.height as usize).then_some((x, y))
            });
            let frame = match t.backend.capture_if_changed(cancel)? {
                Some(f) => f,
                None if self.initialized && !(switched && local.is_some()) => continue,
                None => t.backend.capture_rgba(cancel)?,
            };
            if (frame.width, frame.height) != (t.output.width as usize, t.output.height as usize) {
                return Err(PlatformError::Capture("Unexpected monitor size".into()));
            }
            if let (Some(lens), Some((x, y))) = (&self.lens, local) {
                validate_rgba_frame(frame.width, frame.height, &frame.rgba)?;
                lens.gap.paint(&mut self.canvas, self.width, &frame, x, y);
            }
            let scaled = resample_rgba(
                &frame.rgba,
                frame.width,
                frame.height,
                t.w,
                t.h,
                fast_image_resize::FilterType::CatmullRom,
            )?;
            for (row, src) in scaled.chunks_exact(t.w * 4).enumerate() {
                let pos = ((t.y + row) * self.width + t.x) * 4;
                self.canvas[pos..pos + src.len()].copy_from_slice(src);
            }
            changed = true;
        }
        self.layout.check_desktop(&crate::list_displays_detailed()?)?;
        self.shown = focus;
        self.initialized = true;
        Ok(changed.then(|| CapturedFrame {
            width: self.width,
            height: self.height,
            rgba: self.canvas.clone(),
            updated_display: None,
            generation: 0,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn layout() -> DisplayDiscovery {
        let outputs = [(-1920, 352, 1920, 1080), (0, 0, 2560, 1440), (2560, 0, 2560, 1440)];
        DisplayDiscovery::with_authority(
            outputs
                .into_iter()
                .enumerate()
                .map(|(i, (x, y, width, height))| DisplayInfo {
                    id: i as u32,
                    name: format!("Display {i}"),
                    x,
                    y,
                    width,
                    height,
                    scale_factor: 1.,
                    is_primary: i == 1,
                })
                .collect(),
            DisplayCoordinateSpace::Physical,
            true,
        )
    }

    #[test]
    fn lens_uses_only_real_gaps_and_preserves_edge_pixels() {
        let mut l = layout();
        let gap = ReadingLens::for_layout(&l, 12).unwrap().unwrap().gap;
        assert_eq!(gap, Gap { x: 0, y: 0, w: 1047, h: 192 });
        l.displays.remove(0);
        assert!(ReadingLens::for_layout(&l, 12).unwrap().is_none());
        let mut canvas = vec![70; 9 * 6 * 4];
        let frame = CapturedFrame {
            width: 4,
            height: 3,
            rgba: (0..12).flat_map(|v| [v; 4]).collect(),
            updated_display: None,
            generation: 0,
        };
        let gap = Gap { x: 1, y: 1, w: 6, h: 4 };
        gap.paint(&mut canvas, 9, &frame, 3, 2);
        for y in 0..6 {
            for x in 0..9 {
                let expected =
                    if (1..7).contains(&x) && (1..5).contains(&y) { 5 + (x - 1) / 2 + 4 * ((y - 1) / 2) } else { 70 };
                assert_eq!(canvas[(9 * y + x) * 4], expected as u8);
            }
        }
        gap.clear(&mut canvas, 9);
        assert_eq!(canvas.iter().filter(|v| **v == 0).count(), 6 * 4 * 4);
    }

    #[tokio::test]
    async fn inspect_uses_the_last_valid_move_and_clears_on_next_action() {
        use opendyv_protocol::{CommandBody, CommandKind};
        let l = layout();
        let lens = ReadingLens::for_layout(&l, 12).unwrap().unwrap();
        let exec = crate::DesktopCommandExecutor::new(
            crate::ExecutorConfig { dry_run: true, display: l.desktop_bounds().unwrap(), force_backend: None },
            Arc::new(crate::OverlayState::new()),
        )
        .unwrap()
        .with_video_frame(3840, 786)
        .with_reading_lens(Some(lens.clone()));
        let inspect = CommandBody::empty(CommandKind::Inspect);
        let mut mv = CommandBody::empty(CommandKind::Move);
        for (x, expected) in [(480., -1040), (1920., 1600), (3360., 4240)] {
            mv.x = Some(x);
            mv.y = Some(393.);
            assert!(exec.execute("move", &mv).await.ok);
            assert!(lens.focus().is_none());
            assert_eq!(exec.execute("inspect", &inspect).await.output.as_deref(), Some("reading_lens"));
            assert_eq!(lens.focus(), Some((expected, 720)));
        }
        exec.execute("click", &CommandBody::empty(CommandKind::Click)).await;
        assert!(lens.focus().is_none());
        mv.x = Some(4000.);
        assert!(!exec.execute("bad", &mv).await.ok);
        exec.execute("inspect", &inspect).await;
        assert!(lens.focus().is_none());
    }

    #[test]
    fn signed_virtual_desktop_preserves_offsets_and_gaps() {
        let layout = layout();
        let b = layout.desktop_bounds().unwrap();
        assert_eq!((b.x, b.y, b.width, b.height), (-1920, 0, 7040, 1440));
        let (w, h) = compute_encoded_dimensions(b.width, b.height, 0, 12).unwrap();
        assert!(w > 1280 && w.div_ceil(16) * h.div_ceil(16) <= 3600);
        for d in &layout.displays {
            let px = d.x + d.width as i32 / 2;
            let py = d.y + d.height as i32 / 2;
            let (x, y) =
                b.resolve_point((px - b.x) as f64 / b.width as f64, (py - b.y) as f64 / b.height as f64, Some(true));
            assert!(x.abs_diff(px) <= 1 && y.abs_diff(py) <= 1);
        }
        assert!(edge(352, 1440, h) > 0);
        assert_eq!(edge(7040, 7040, w), w);
    }

    #[test]
    fn high_resolution_desktop_preserves_aspect_and_level_limits() {
        let (w, h) = dimensions_at_level(7040, 1440, 0, 12, VideoLevel::Desktop).unwrap();
        assert_eq!((w, h), (3840, 786));
        assert_eq!(edge(7040, 7040, w), w);
        for fps in [12, 60, 120] {
            let (w, h) = dimensions_at_level(7680, 4320, 0, fps, VideoLevel::Desktop).unwrap();
            let blocks = w.div_ceil(16) * h.div_ceil(16);
            assert!(w <= 3840 && h <= 2160 && blocks <= 36_864 && blocks * fps as usize <= 983_040);
        }
    }

    #[test]
    fn changes_including_same_bounds_are_rejected() {
        let a = layout();
        let mut b = a.clone();
        b.displays.reverse();
        assert!(a.check_desktop(&b).is_ok());
        b.displays[2].y -= 1;
        assert_eq!(a.desktop_bounds().unwrap(), b.desktop_bounds().unwrap());
        assert!(a.check_desktop(&b).is_err());
        b.displays.pop();
        assert!(a.check_desktop(&b).is_err());
        b.displays[0].x = 0;
        assert!(b.desktop_bounds().is_err());
    }
}
