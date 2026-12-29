//! One asynchronous ScreenCaptureKit request at a time, already scaled in the
//! compositor. No streams, full desktop bitmaps, tab activation or disk staging.
use block2::RcBlock;
use objc2::AnyThread;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSDictionary, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
};
use std::{sync::mpsc::channel, time::Duration};

#[derive(Debug)]
pub struct Job {
    pub window: u32,
    pub pid: i32,
    pub recipients: Vec<(String, String)>,
}

pub fn capture(job: Job) -> (Job, Option<Vec<u8>>) {
    let (tx, rx) = channel();
    let id = job.window;
    let pid = job.pid;
    // ScreenCaptureKit owns copies of both completion blocks. Only JPEG bytes
    // cross back to the worker, no borrowed ObjC objects escape a callback.
    unsafe {
        let list = RcBlock::new(move |content: *mut SCShareableContent, _: *mut NSError| {
            let Some(content) = content.as_ref() else {
                return;
            };
            let Some(w) = content.windows().iter().find(|w| {
                w.windowID() == id && w.owningApplication().is_some_and(|a| a.processID() == pid)
            }) else {
                return;
            };
            let filter =
                SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &w);
            let cfg = SCStreamConfiguration::new();
            let size = w.frame().size;
            let scale = (560.0 / size.width.max(1.))
                .min(360.0 / size.height.max(1.))
                .min(1.);
            cfg.setWidth((size.width * scale).max(1.) as usize);
            cfg.setHeight((size.height * scale).max(1.) as usize);
            cfg.setShowsCursor(false);
            cfg.setIgnoreShadowsSingleWindow(true);
            let tx = tx.clone();
            let done = RcBlock::new(move |img: *mut CGImage, _: *mut NSError| {
                let Some(image) = img.as_ref() else { return };
                let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image);
                if let Some(jpeg) = bitmap.representationUsingType_properties(
                    NSBitmapImageFileType::JPEG,
                    &NSDictionary::new(),
                ) {
                    let _ = tx.send(jpeg.to_vec());
                }
            });
            SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
                &filter,
                &cfg,
                Some(&done),
            );
        });
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(true,false,&list);
    }
    (job, rx.recv_timeout(Duration::from_secs(4)).ok())
}
