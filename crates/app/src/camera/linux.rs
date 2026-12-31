//! The cameras of a Linux computer: those of Video4Linux2 ([`super::v4l2`]) first, then those
//! only PipeWire has ([`super::pipewire`]).

use std::os::unix::fs::MetadataExt;

use super::pipewire::{self, PipeWireCameras};
use super::v4l2::V4l2Cameras;
use super::{CameraError, CameraInfo, Cameras, Capture};

/// Both kinds of cameras in one list.
#[derive(Debug, Clone)]
pub struct LinuxCameras {
    pipewire: PipeWireCameras,
}

impl LinuxCameras {
    /// With PipeWire's programs looked for on `PATH`.
    #[must_use]
    pub fn from_env() -> Self {
        Self {
            pipewire: PipeWireCameras::new(std::env::var_os("PATH")),
        }
    }
}

impl Cameras for LinuxCameras {
    fn list(&self) -> Result<Vec<CameraInfo>, CameraError> {
        let mut cameras = V4l2Cameras.list()?;
        // The device numbers of the cameras listed already.
        let taken: Vec<u64> = cameras
            .iter()
            .filter_map(|c| std::fs::metadata(&c.id).ok())
            .map(|m| m.rdev())
            .collect();
        cameras.extend(self.pipewire.list_without(&taken));
        Ok(cameras)
    }

    fn open(&self, camera: &CameraInfo) -> Result<Box<dyn Capture>, CameraError> {
        if pipewire::owns(camera) {
            self.pipewire.open(camera)
        } else {
            V4l2Cameras.open(camera)
        }
    }
}
