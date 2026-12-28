use crate::http_bridge::AgentCommandQueues;
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};
use unagent_core::ScreenshotResponse;

pub(crate) fn handle_screenshot_requests(
    mut commands: Commands,
    mut queues: ResMut<AgentCommandQueues>,
) {
    while let Some((req, reply)) = queues.screenshots.pop_front() {
        let reply_slot = Arc::new(Mutex::new(Some(reply)));
        let path_str = req.path;

        commands.spawn(Screenshot::primary_window()).observe(
            move |captured: On<ScreenshotCaptured>| {
                let result = save_screenshot_image(&captured.image, &path_str);
                if let Some(tx) = reply_slot
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .take()
                {
                    let _ = tx.send(result);
                }
            },
        );
    }
}

fn save_screenshot_image(image: &Image, path_str: &str) -> Result<ScreenshotResponse, String> {
    let path = Path::new(path_str);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory {}: {}", parent.display(), e))?;
    }

    let dyn_img = image
        .clone()
        .try_into_dynamic()
        .map_err(|e| format!("failed to convert screenshot image: {:?}", e))?;
    let width = dyn_img.width();
    let height = dyn_img.height();

    dyn_img
        .save_with_format(path, image::ImageFormat::Png)
        .map_err(|e| format!("failed to save PNG {}: {}", path.display(), e))?;

    Ok(ScreenshotResponse {
        path: path_str.to_string(),
        width,
        height,
    })
}
