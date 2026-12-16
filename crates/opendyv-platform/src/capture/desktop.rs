use super::*;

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
        let display = layout.desktop_bounds()?;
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
        let backend =
            Box::new(Desktop { layout, tiles, width, height, canvas: vec![0; width * height * 4], initialized: false });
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
        let mut changed = false;
        for t in &mut self.tiles {
            if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
                return Err(PlatformError::Capture("Capture cancelled".into()));
            }
            let frame = match t.backend.capture_if_changed(cancel)? {
                Some(f) => f,
                None if self.initialized => continue,
                None => t.backend.capture_rgba(cancel)?,
            };
            if (frame.width, frame.height) != (t.output.width as usize, t.output.height as usize) {
                return Err(PlatformError::Capture("Unexpected monitor size".into()));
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
