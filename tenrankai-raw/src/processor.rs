//! Runs a program that makes pictures from RAW files.

use crate::xmp::Settings;
use crate::{CameraRawEdits, RENDER_VERSION};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

/// Goes up when the same settings give another picture
const PROFILE_VERSION: u32 = 1;
const MAX_OUTPUT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_MESSAGE_BYTES: usize = 4096;

/// Which program to run. This names a command, so it must only come from the
/// file of whoever runs the server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RawProcessorConfig {
    /// A name to look for in the PATH, or a whole path
    pub program: String,
    /// What to run the program with, where `{input}`, `{output}`, `{xmp}` and
    /// `{size}` stand for the RAW file, the JPEG or PNG to write, the XMP
    /// file and the longest side. Empty for RawTherapee.
    pub arguments: Vec<String>,
    /// Whether the program crops the picture as the XMP file says. If not,
    /// the server does it.
    pub crops: bool,
    /// The longest side of the picture in pixels
    pub max_size: u32,
    pub timeout_seconds: u64,
}

impl Default for RawProcessorConfig {
    fn default() -> Self {
        Self {
            program: "rawtherapee-cli".to_string(),
            arguments: Vec::new(),
            crops: false,
            max_size: 4096,
            timeout_seconds: 120,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProcessorError {
    #[error("Invalid [raw_processor]: {0}")]
    Config(&'static str),
    #[error("Failed to run {program}: {message}")]
    Program { program: String, message: String },
    #[error("The RAW processor took too long")]
    Timeout,
    #[error("Stopped")]
    Cancelled,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl RawProcessorConfig {
    pub fn validate(&self) -> Result<(), ProcessorError> {
        let has = |part: &str| {
            self.arguments
                .iter()
                .any(|argument| argument.contains(part))
        };
        if self.program.trim().is_empty() {
            return Err(ProcessorError::Config("program is empty"));
        }
        if !self.arguments.is_empty() && !(has("{input}") && has("{output}")) {
            return Err(ProcessorError::Config(
                "arguments need {input} and {output}",
            ));
        }
        if !(256..=65_535).contains(&self.max_size) {
            return Err(ProcessorError::Config("max_size must be 256 to 65535"));
        }
        if self.timeout_seconds == 0 {
            return Err(ProcessorError::Config("timeout_seconds is 0"));
        }
        Ok(())
    }

    /// Changes whenever the pictures may come out different
    pub fn revision(&self) -> String {
        format!(
            "{PROFILE_VERSION} {RENDER_VERSION} {} {:?} {} {}",
            self.program, self.arguments, self.crops, self.max_size
        )
    }

    /// What the server still has to do to the picture: turn and crop it, and
    /// move the sliders that RawTherapee doesn't have
    pub fn remaining_edits(&self, settings: &Settings) -> CameraRawEdits {
        if self.crops {
            return CameraRawEdits::default();
        }
        let edits = settings.edits();
        let frame = CameraRawEdits {
            crop: edits.crop,
            orientation: edits.orientation,
            ..Default::default()
        };
        if !self.arguments.is_empty() {
            return frame;
        }
        CameraRawEdits {
            whites: edits.whites,
            blacks: edits.blacks,
            brightness: edits.brightness,
            ..frame
        }
    }

    /// The picture that the program makes of a RAW file, upright and with a
    /// longest side of `size`
    pub async fn run(
        &self,
        raw: &[u8],
        extension: &str,
        xmp: &str,
        size: u32,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, ProcessorError> {
        let directory = tempfile::Builder::new()
            .prefix("tenrankai-raw-")
            .tempdir()?;
        let extension: String = extension
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        let at = |name: &str| directory.path().join(name);
        let input = at(&format!("photo.{extension}"));
        let output = at("picture.jpg");
        let sidecar = at("photo.xmp");
        tokio::fs::write(&input, raw).await?;
        tokio::fs::write(&sidecar, xmp).await?;

        let mut command = Command::new(&self.program);
        if self.arguments.is_empty() {
            let profile = at("photo.pp3");
            tokio::fs::write(&profile, rawtherapee_profile(&Settings::read(xmp), size)).await?;
            command
                .env("RT_SETTINGS", at("settings"))
                .env("RT_CACHE", at("cache"))
                .arg("-q")
                .arg("-Y")
                .arg("-o")
                .arg(&output)
                .arg("-p")
                .arg(&profile)
                .args(["-j95", "-js3", "-c"])
                .arg(&input);
        } else {
            command.args(self.filled_in(&input, &output, &sidecar, size));
        }
        self.wait_for(command.current_dir(directory.path()), cancel)
            .await?;

        let file = tokio::fs::File::open(&output)
            .await
            .map_err(|_| self.failed("it wrote no picture"))?;
        let mut picture = Vec::new();
        file.take(MAX_OUTPUT_BYTES + 1)
            .read_to_end(&mut picture)
            .await?;
        if picture.is_empty() || picture.len() as u64 > MAX_OUTPUT_BYTES {
            return Err(self.failed("the picture is empty or too large"));
        }
        Ok(picture)
    }

    fn filled_in(&self, input: &Path, output: &Path, xmp: &Path, size: u32) -> Vec<String> {
        let size = size.to_string();
        let values = [
            ("{input}", input.to_string_lossy()),
            ("{output}", output.to_string_lossy()),
            ("{xmp}", xmp.to_string_lossy()),
            ("{size}", size.as_str().into()),
        ];
        self.arguments
            .iter()
            .map(|argument| {
                values.iter().fold(argument.clone(), |text, (name, value)| {
                    text.replace(name, value)
                })
            })
            .collect()
    }

    fn failed(&self, message: impl Into<String>) -> ProcessorError {
        ProcessorError::Program {
            program: self.program.clone(),
            message: message.into(),
        }
    }

    async fn wait_for(
        &self,
        command: &mut Command,
        cancel: &CancellationToken,
    ) -> Result<(), ProcessorError> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| self.failed(e.to_string()))?;
        let stderr = child.stderr.take();
        let finished = async {
            let (status, message) = tokio::join!(child.wait(), start_of(stderr));
            let status = status?;
            if status.success() {
                return Ok(());
            }
            Err(self.failed(format!("{status}: {}", message.trim())))
        };
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(ProcessorError::Cancelled),
            result = tokio::time::timeout(Duration::from_secs(self.timeout_seconds), finished) =>
                result.unwrap_or(Err(ProcessorError::Timeout)),
        };
        if result.is_err() {
            let _ = child.kill().await;
        }
        result
    }

    /// Where the program is, if the server can find it
    pub fn find_program(&self) -> Option<PathBuf> {
        let program = Path::new(&self.program);
        if program.components().count() > 1 {
            return program.is_file().then(|| program.to_path_buf());
        }
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|directory| directory.join(program))
            .find(|path| path.is_file())
    }
}

/// Reads everything, so that the program never waits, and keeps the start
async fn start_of(stream: Option<tokio::process::ChildStderr>) -> String {
    let Some(mut stream) = stream else {
        return String::new();
    };
    let (mut kept, mut buffer) = (Vec::new(), [0; 4096]);
    while let Ok(length @ 1..) = stream.read(&mut buffer).await {
        let room = MAX_MESSAGE_BYTES - kept.len();
        kept.extend(&buffer[..length.min(room)]);
    }
    String::from_utf8_lossy(&kept).into_owned()
}

/// Lightroom settings in the terms of RawTherapee. The tone curve comes from
/// the camera's preview, which is closer to Lightroom's look than the colour
/// profiles that RawTherapee brings.
fn rawtherapee_profile(settings: &Settings, size: u32) -> String {
    let edits = settings.edits();
    let percent = |value: f32| (value * 100.0).round() as i32;
    let white_balance = match (settings.temperature(), settings.is_as_shot()) {
        (Some(temperature), false) => format!(
            "Setting=Custom\nTemperature={}\nGreen={:.3}",
            temperature.clamp(1500.0, 60_000.0) as i32,
            (-settings.tint() / 300.0).exp2().clamp(0.1, 10.0)
        ),
        _ => "Setting=Camera".to_string(),
    };
    let saturation = if edits.grayscale {
        -100
    } else {
        percent(edits.saturation)
    };
    format!(
        "[Exposure]
Auto=false
Compensation={exposure:.2}
Contrast={contrast}
Saturation={saturation}
Black=0
HistogramMatching=true

[HLRecovery]
Enabled=true
Method=Coloropp

[White Balance]
Enabled=true
{white_balance}

[Shadows & Highlights]
Enabled=true
Highlights={highlights}
Shadows={shadows}
Radius=40

[Vibrance]
Enabled=true
Pastels={pastels}
Saturated={saturated}

[Color Management]
InputProfile=(cameraICC)
ToneCurve=false
ApplyLookTable=false
ApplyBaselineExposureOffset=false
ApplyHueSatMap=false
OutputProfile=RTv4_sRGB

[Coarse Transformation]
Rotate=0

[Resize]
Enabled=true
Scale=1
AppliesTo=Cropped area
Method=Lanczos
DataSpecified=3
Width={size}
Height={size}
AllowUpscaling=false
",
        exposure = edits.exposure,
        contrast = (edits.contrast * 40.0) as i32,
        highlights = percent(-edits.highlights).max(0),
        shadows = percent(edits.shadows).max(0),
        pastels = percent(edits.vibrance),
        saturated = percent(edits.vibrance / 2.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_its_settings() {
        assert!(RawProcessorConfig::default().validate().is_ok());
        let with = |arguments: &[&str]| RawProcessorConfig {
            arguments: arguments.iter().map(|part| part.to_string()).collect(),
            ..Default::default()
        };
        assert!(with(&["{input}", "{output}"]).validate().is_ok());
        assert!(with(&["{input}"]).validate().is_err());
        assert_ne!(with(&["-a"]).revision(), with(&["-b"]).revision());
    }

    #[test]
    fn translates_lightroom_settings() {
        let xmp = r#"<x:xmpmeta><rdf:RDF><rdf:Description crs:ProcessVersion="11.0" crs:WhiteBalance="Custom" crs:Temperature="4300" crs:Tint="+30" crs:Exposure2012="-0.35" crs:Highlights2012="-40" crs:Shadows2012="-10" crs:Vibrance="+20"/></rdf:RDF></x:xmpmeta>"#;
        let profile = rawtherapee_profile(&Settings::read(xmp), 2000);
        for line in [
            "Compensation=-0.35",
            "Setting=Custom",
            "Temperature=4300",
            "Green=0.933",
            "Highlights=40",
            "Shadows=0",
            "Pastels=20",
            "Saturated=10",
            "Width=2000",
        ] {
            assert!(profile.lines().any(|found| found == line), "{line}");
        }
        let as_shot = xmp.replace("Custom", "As Shot");
        assert!(rawtherapee_profile(&Settings::read(&as_shot), 2000).contains("Setting=Camera"));
    }

    #[test]
    fn leaves_to_the_server_what_the_program_does_not_do() {
        let xmp = r#"<x:xmpmeta><rdf:RDF><rdf:Description crs:ProcessVersion="11.0" crs:Exposure2012="1" crs:Whites2012="50" crs:HasCrop="True" crs:CropRight="0.5"/></rdf:RDF></x:xmpmeta>"#;
        let settings = Settings::read(xmp);
        let left = |arguments: &[&str], crops| {
            let config = RawProcessorConfig {
                arguments: arguments.iter().map(|part| part.to_string()).collect(),
                crops,
                ..Default::default()
            };
            let edits = config.remaining_edits(&settings);
            (edits.exposure, edits.whites, edits.crop.is_some())
        };
        assert_eq!(left(&[], false), (0.0, 0.5, true));
        assert_eq!(left(&["{input}"], false), (0.0, 0.0, true));
        assert_eq!(left(&["{input}"], true), (0.0, 0.0, false));
    }

    #[cfg(unix)]
    mod programs {
        use super::*;

        fn shell(script: &str) -> RawProcessorConfig {
            RawProcessorConfig {
                program: "/bin/sh".to_string(),
                arguments: ["-c", script, "sh", "{input}", "{output}", "{xmp}", "{size}"]
                    .map(str::to_string)
                    .to_vec(),
                timeout_seconds: 1,
                ..Default::default()
            }
        }

        async fn run(script: &str) -> Result<Vec<u8>, ProcessorError> {
            let cancel = CancellationToken::new();
            shell(script).run(b"raw", "CR2", "xmp", 300, &cancel).await
        }

        #[tokio::test]
        async fn hands_over_the_files_and_takes_the_picture() {
            let made = run(r#"cat "$1" "$3" > "$2"; printf ' %s %s' "$4" "${1##*/}" >> "$2""#);
            assert_eq!(made.await.unwrap(), b"rawxmp 300 photo.CR2");
        }

        #[tokio::test]
        async fn says_what_went_wrong() {
            let error = run("echo no such camera >&2; exit 3").await.unwrap_err();
            assert!(error.to_string().contains("no such camera"), "{error}");
            let error = run("exit 0").await.unwrap_err();
            assert!(error.to_string().contains("no picture"), "{error}");
            assert!(matches!(
                run("exec sleep 20").await,
                Err(ProcessorError::Timeout)
            ));
            let cancel = CancellationToken::new();
            cancel.cancel();
            let config = shell("exec sleep 20");
            let stopped = config.run(b"", "CR2", "", 300, &cancel).await;
            assert!(matches!(stopped, Err(ProcessorError::Cancelled)));
        }
    }
}
