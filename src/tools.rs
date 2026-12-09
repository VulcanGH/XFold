use serde_json::Value;
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

use crate::runner::Preset;

pub struct Invocation {
    pub exe: PathBuf,
    pub args: Vec<OsString>,
}

pub fn bundle_root() -> io::Result<PathBuf> {
    let host = std::env::current_exe()?;
    host.ancestors()
        .skip(1)
        .find_map(|dir| {
            let bundle = dir.join("tools/bin");
            (dir.join("Cargo.toml").is_file() || host.parent() == Some(dir))
                .then_some(bundle)
                .filter(|p| p.is_dir())
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "cannot locate app-private tools/bin beside xfold.exe or at the development root",
            )
        })
}

pub struct Tools {
    harletty: PathBuf,
    harlettizer: PathBuf,
}

impl Tools {
    pub fn resolve() -> io::Result<Self> {
        let root = bundle_root()?;
        let resolve = |relative| root.join(relative).canonicalize();
        Ok(Self {
            harletty: resolve("harletty/harletty.exe")?,
            harlettizer: resolve("harlettizer/harlettizer.exe")?,
        })
    }

    pub fn info(&self, path: &Path, config: &Path, codec: &str) -> Invocation {
        Invocation {
            exe: self.harletty.clone(),
            args: vec![
                "info".into(),
                "--codec".into(),
                codec.into(),
                "--strict".into(),
                "--json".into(),
                "--max-seconds".into(),
                "20".into(),
                "--config".into(),
                config.into(),
                "--".into(),
                path.into(),
            ],
        }
    }

    pub fn decode(&self, input: &Path, master_base: &Path, config: &Path) -> Invocation {
        Invocation {
            exe: self.harletty.clone(),
            args: vec![
                "decode".into(),
                "--codec".into(),
                "dts".into(),
                "--strict".into(),
                "--bed-conform".into(),
                "--output-path".into(),
                master_base.into(),
                "--config".into(),
                config.into(),
                "--".into(),
                input.into(),
            ],
        }
    }

    pub fn verify_decode(
        &self,
        output: &Path,
        scratch: &Path,
        config: &Path,
        codec: &str,
    ) -> Invocation {
        Invocation {
            exe: self.harletty.clone(),
            args: vec![
                "decode".into(),
                "--codec".into(),
                codec.into(),
                "--strict".into(),
                "--no-audio".into(),
                "--output-path".into(),
                scratch.into(),
                "--config".into(),
                config.into(),
                "--".into(),
                output.into(),
            ],
        }
    }

    pub fn encode(
        &self,
        preset: Preset,
        master: &Path,
        output: &Path,
        config: &Path,
    ) -> Invocation {
        let mut args: Vec<OsString> = vec!["--config".into(), config.into()];
        let options: &[&str] = match preset {
            Preset::DtsHdMa => &["dts", "--layout", "7.1", "--bits", "24"],
            Preset::TrueHd => &[
                "encode",
                "--cluster",
                "12",
                "--fold-depth",
                "24",
                "--presentations",
            ],
        };
        args.extend(options.iter().map(OsString::from));
        args.extend([
            "--progress".into(),
            "--out".into(),
            output.into(),
            "--".into(),
            master.into(),
        ]);
        Invocation {
            exe: self.harlettizer.clone(),
            args,
        }
    }
}

pub fn prepare_encoder_master(path: &Path) -> io::Result<()> {
    let header = fs::read_to_string(path)?;
    let compatible = encoder_compatible_header(&header);
    if compatible != header {
        fs::write(path, compatible)?;
    }
    Ok(())
}

fn encoder_compatible_header(header: &str) -> String {
    // Harletty 0.9.0 writes these labels as plain scalars. The pinned encoder
    // rejects them and uses the bed and object metadata to render the audio.
    header
        .split_inclusive('\n')
        .filter(|line| {
            !matches!(
                line.trim().strip_prefix("sourceCodec: "),
                Some(
                    "DTS:X-7.1.4+1"
                        | "DTS:X-7.1.4+2"
                        | "DTS:X-7.1.4+3"
                        | "DTS:X-7.1.4+4"
                        | "DTS:X-7.1.4+5"
                        | "DTS:X-5.1+1"
                )
            )
        })
        .collect()
}

pub fn has_complete_truehd_presentations(summary: &str) -> bool {
    summary.lines().any(|line| {
        line.trim_start()
            .strip_prefix("presentations the folds themselves, in every one of ")
            .and_then(|line| line.strip_suffix(" restart intervals"))
            .and_then(|count| count.parse::<u64>().ok())
            .is_some_and(|count| count > 0)
    })
}

pub fn truehd_decoded_samples(log: &str) -> Option<u64> {
    log.lines().rev().find_map(|line| {
        let (_, summary) = line.split_once("Processing complete: ")?;
        let (_, samples) = summary.split_once(" frames, ")?;
        samples.strip_suffix(" samples")?.parse().ok()
    })
}

pub fn validate_input(info: &Value) -> bool {
    info["schema"] == 1
        && info["sample_rate"] == 48000
        && info["spatial"]["kind"] == "dtsx"
        && info["frames_seen"]
            .as_u64()
            .is_some_and(|frames| frames > 0)
}

pub fn validate_output(info: &Value, preset: Preset) -> bool {
    info["schema"] == 1
        && info["sample_rate"] == 48000
        && info["frames_seen"]
            .as_u64()
            .is_some_and(|frames| frames > 0)
        && match preset {
            Preset::DtsHdMa => {
                info["codec"] == "DTS-HD MA" && info["channels"] == 8 && info["spatial"].is_null()
            }
            Preset::TrueHd => {
                info["codec"] == "TrueHD"
                    && info["truehd"]["atmos"] == true
                    && info["spatial"]["kind"] == "atmos"
            }
        }
}

#[cfg(test)]
mod tests {
    use super::encoder_compatible_header;

    #[test]
    fn removes_only_unsupported_source_codec_from_decoder_headers() {
        let start = "version: 0.5.1\r\npresentations:\r\n  - type: home\r\n";
        let rest = "    audio: master.atmos.audio\r\n    metadata: master.atmos.metadata\r\n    objects:\r\n      - ID: 14";
        for label in [
            "DTS:X-7.1.4+1",
            "DTS:X-7.1.4+2",
            "DTS:X-7.1.4+3",
            "DTS:X-7.1.4+4",
            "DTS:X-7.1.4+5",
            "DTS:X-5.1+1",
        ] {
            let header = format!("{start}    sourceCodec: {label}\r\n{rest}");
            assert_eq!(encoder_compatible_header(&header), format!("{start}{rest}"));
        }
        for label in ["DTS:X-7.1.4", "DTS:X-7.1.5", "DTS:X-unknown"] {
            let header = format!("{start}    sourceCodec: {label}\r\n{rest}");
            assert_eq!(encoder_compatible_header(&header), header);
        }
    }
}
