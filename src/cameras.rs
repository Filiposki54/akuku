use std::time::Duration;

const MAX_FPS: u32 = 60;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Main,
    Front,
    Usb,
}

#[derive(Clone, Debug)]
pub struct Lens {
    pub id: String,
    pub kind: Kind,
    pub label: String,
    pub fps: u32,
    pub high_speed: bool,
    pub uhd: bool,
    pub front: bool,
    pub sensor: u32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Direct {
    pub camera_id: String,
    pub label: String,
    pub fps: u32,
    pub high_speed: bool,
    pub front: bool,
    pub sensor: u32,
}

impl Direct {
    pub fn options(&self, screen_angle: u32, max_size: u32) -> Result<String, String> {
        if !crate::tools::is_safe_token(&self.camera_id) {
            return Err("Invalid camera id".into());
        }
        let turn = if self.front {
            (self.sensor + screen_angle) % 360
        } else {
            (self.sensor + 360 - screen_angle % 360) % 360
        };
        let camera = if self.high_speed {
            format!(
                "camera_id={} camera_size=1920x1080 camera_fps=120 camera_high_speed=true",
                self.camera_id
            )
        } else {
            format!(
                "camera_id={} camera_ar=16:9 max_size={max_size} camera_fps={}",
                self.camera_id, self.fps
            )
        };
        Ok(format!("{camera} capture_orientation={turn}"))
    }

    pub fn describe(&self) -> String {
        if self.high_speed {
            format!("{} · high-speed 120 fps", self.label)
        } else {
            format!("{} · {} fps over USB", self.label, self.fps)
        }
    }
}

pub fn sixty(lens: &Lens) -> Option<Direct> {
    (lens.high_speed || lens.fps >= MAX_FPS).then(|| Direct {
        camera_id: lens.id.clone(),
        label: lens.label.clone(),
        fps: MAX_FPS,
        high_speed: lens.high_speed,
        front: lens.front,
        sensor: lens.sensor,
    })
}

pub fn plain(lens: &Lens) -> Direct {
    Direct {
        camera_id: lens.id.clone(),
        label: lens.label.clone(),
        fps: lens.fps,
        high_speed: false,
        front: lens.front,
        sensor: lens.sensor,
    }
}

struct Listed {
    id: String,
    front: bool,
    fps: u32,
    high_speed: bool,
    uhd: bool,
    logical: bool,
}

fn parse_list(text: &str) -> Vec<Listed> {
    let mut out: Vec<Listed> = Vec::new();
    let mut in_high_speed = false;
    let mut current_valid = false;
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("--camera-id=") {
            in_high_speed = false;
            let id = rest.split_whitespace().next().unwrap_or_default();
            if !crate::tools::is_safe_token(id) {
                current_valid = false;
                continue;
            }
            current_valid = true;
            let fps = between(rest, "fps={", "}")
                .map(|list| {
                    list.split(',')
                        .filter_map(|v| v.trim().parse().ok())
                        .filter(|&f| f <= MAX_FPS)
                        .max()
                })
                .unwrap_or_default()
                .unwrap_or(30);
            let logical = between(rest, "zoom-range=[", "]")
                .and_then(|z| z.split(", ").next())
                .and_then(|min| min.replace(',', ".").parse::<f32>().ok())
                .is_some_and(|min| min < 1.0);
            out.push(Listed {
                id: id.to_string(),
                front: rest.contains("(front"),
                fps,
                high_speed: false,
                uhd: false,
                logical,
            });
        } else if line.starts_with("High speed capture") {
            in_high_speed = true;
        } else if current_valid && !in_high_speed && line == "- 3840x2160" {
            if let Some(last) = out.last_mut() {
                last.uhd = true;
            }
        } else if current_valid && in_high_speed && line.starts_with("- 1920x1080") {
            let fast = between(line, "fps={", "}").is_some_and(|list| {
                list.split(',')
                    .filter_map(|v| v.trim().parse::<u32>().ok())
                    .any(|f| f >= 120)
            });
            if let Some(last) = out.last_mut() {
                last.high_speed |= fast;
            }
        }
    }
    out
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let from = text.find(start)? + start.len();
    let len = text[from..].find(end)?;
    Some(&text[from..from + len])
}

#[derive(Default, Clone, Copy)]
struct Optics {
    focal: f32,
    min_focus: f32,
    sensor_width: f32,
    orientation: Option<u32>,
}

impl Optics {
    fn fov(&self) -> Option<f32> {
        (self.focal > 0.0 && self.sensor_width > 0.0)
            .then(|| 2.0 * (self.sensor_width / (2.0 * self.focal)).atan().to_degrees())
    }
}

fn parse_optics(text: &str) -> Vec<(String, Optics)> {
    let mut out: Vec<(String, Optics)> = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line.contains("static information") {
            let id = line
                .split(" (")
                .next()
                .and_then(|h| h.rsplit('/').next())
                .unwrap_or_default();
            out.push((id.trim().to_string(), Optics::default()));
            continue;
        }
        let Some((_, optics)) = out.last_mut() else {
            continue;
        };
        let field = if line.contains("lens.info.availableFocalLengths") {
            1
        } else if line.contains("lens.info.minimumFocusDistance") {
            2
        } else if line.contains("sensor.info.physicalSize") {
            3
        } else if line.contains("android.sensor.orientation") {
            4
        } else {
            continue;
        };
        let Some(values) = lines.next() else { break };
        let first = values
            .trim()
            .trim_matches(['[', ']'])
            .split_whitespace()
            .next()
            .and_then(|v| v.parse().ok());
        if let Some(v) = first {
            match field {
                1 => optics.focal = v,
                2 => optics.min_focus = v,
                3 => optics.sensor_width = v,
                _ => optics.orientation = Some(v as u32),
            }
        }
    }
    out
}

fn adb_shell(serial: &str, command: &str) -> Option<String> {
    let mut cmd = crate::tools::command("adb");
    cmd.args(["-s", serial, "shell", command]);
    let out = crate::tools::run_output(&mut cmd, PROBE_TIMEOUT).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn name(listed: &[Listed], optics: &[(String, Optics)]) -> Vec<Lens> {
    let optics_of = |id: &str| optics.iter().find(|(i, _)| i == id).map(|(_, o)| *o);
    let visible: Vec<&Listed> = listed.iter().filter(|l| !l.logical).collect();
    let main_id = visible.iter().find(|l| !l.front).map(|l| l.id.clone());
    let main_fov = main_id.as_deref().and_then(optics_of).and_then(|o| o.fov());
    let (mut back_no, mut front_no) = (0, 0);
    visible
        .iter()
        .map(|l| {
            let o = optics_of(&l.id).unwrap_or_default();
            let (kind, label) = if l.front {
                front_no += 1;
                if front_no == 1 {
                    (Kind::Front, "Front".to_string())
                } else {
                    (Kind::Usb, format!("Front {front_no}"))
                }
            } else {
                back_no += 1;
                if Some(&l.id) == main_id.as_ref() {
                    (Kind::Main, "Main".to_string())
                } else {
                    let macro_lens = o.min_focus >= 14.0;
                    let label = match (o.fov(), main_fov) {
                        (Some(fov), Some(main)) if fov > main * 1.2 => {
                            if macro_lens {
                                "Wide / macro".to_string()
                            } else {
                                "Wide".to_string()
                            }
                        }
                        (Some(fov), Some(main)) if fov < main * 0.8 => {
                            let zoom =
                                (main / 2.0).to_radians().tan() / (fov / 2.0).to_radians().tan();
                            format!("Tele {zoom:.1}×")
                        }
                        _ if macro_lens => "Macro".to_string(),
                        _ if o.focal > 0.0 && o.min_focus == 0.0 => "Auxiliary".to_string(),
                        _ => format!("Back {back_no}"),
                    };
                    (Kind::Usb, label)
                }
            };
            let sensor = o.orientation.unwrap_or(if l.front { 270 } else { 90 });
            Lens {
                id: l.id.clone(),
                kind,
                label,
                fps: l.fps,
                high_speed: l.high_speed,
                uhd: l.uhd,
                front: l.front,
                sensor,
            }
        })
        .collect()
}

pub fn probe(serial: &str, server_command: &str) -> Vec<Lens> {
    let Some(list) = adb_shell(
        serial,
        &format!("{server_command} list_cameras=true list_camera_sizes=true"),
    ) else {
        return Vec::new();
    };
    let listed = parse_list(&list);
    let optics = adb_shell(
        serial,
        "dumpsys media.camera | grep -A1 -E 'static information|availableFocalLengths|minimumFocusDistance|physicalSize|android.sensor.orientation'",
    )
    .map(|t| parse_optics(&t))
    .unwrap_or_default();
    name(&listed, &optics)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "[server] INFO: List of cameras:
    --camera-id=0    (back, 4000x3008, fps={10, 15, 24, 30}, zoom-range=[1, 10])
        - 4000x3008
        - 3840x2160
      High speed capture (--camera-high-speed):
        - 3840x2160 (fps={120, 240, 480})
        - 1920x1080 (fps={120, 240, 480})
    --camera-id=1    (front, 2328x1748, fps={10, 15, 24, 30}, zoom-range=[1, 10])
    --camera-id=2    (back, 4096x3072, fps={10, 15, 24, 30}, zoom-range=[1, 10])
    --camera-id=3    (back, 3264x2448, fps={10, 15, 24, 29}, zoom-range=[1, 10])
    --camera-id=4    (back, 1600x1200, fps={15, 24, 30}, zoom-range=[1, 10])
    --camera-id=5    (back, 8000x6016, fps={10, 15, 24, 30}, zoom-range=[0,66, 30])";

    fn block(id: u32, focal: f32, focus: f32, width: f32) -> String {
        format!(
            "== Camera HAL device device@3.5/legacy/{id} (v3.5) static information: ==\n\
             \x20     android.lens.info.availableFocalLengths (90002): float[1]\n        [{focal} ]\n\
             \x20     android.lens.info.minimumFocusDistance (90005): float[1]\n        [{focus} ]\n\
             \x20     android.sensor.info.physicalSize (f0005): float[2]\n        [{width} 6.7 ]\n"
        )
    }

    #[test]
    fn oneplus_9_pro() {
        let dump = [
            block(0, 6.064, 10.0, 8.96),
            block(1, 3.74, 0.0, 4.656),
            block(2, 3.5, 25.0, 8.192),
            block(3, 7.4, 2.857, 3.29),
            block(4, 1.77, 0.0, 2.8),
        ]
        .concat();
        let lenses = name(&parse_list(LIST), &parse_optics(&dump));
        let labels: Vec<_> = lenses
            .iter()
            .map(|l| (l.id.as_str(), l.label.as_str(), l.fps, l.high_speed))
            .collect();
        assert_eq!(
            labels,
            [
                ("0", "Main", 30, true),
                ("1", "Front", 30, false),
                ("2", "Wide / macro", 30, false),
                ("3", "Tele 3.3×", 29, false),
                ("4", "Auxiliary", 30, false),
            ]
        );
        assert_eq!(lenses[0].kind, Kind::Main);
        assert_eq!(lenses[1].kind, Kind::Front);
        assert_eq!(
            lenses.iter().map(|l| l.uhd).collect::<Vec<_>>(),
            [true, false, false, false, false]
        );
    }

    #[test]
    fn without_optics() {
        let lenses = name(&parse_list(LIST), &[]);
        assert_eq!(lenses[2].label, "Back 2");
    }

    #[test]
    fn rejects_unsafe_camera_ids_without_corrupting_previous_camera() {
        let malicious = "\
    --camera-id=0 (back, 1920x1080, fps={30})
    --camera-id=1;id (back, 3840x2160, fps={30})
        - 3840x2160
      High speed capture (--camera-high-speed):
        - 1920x1080 (fps={120})
    --camera-id=$(whoami) (front, 1920x1080, fps={30})
    --camera-id= (front, 1920x1080, fps={30})";
        let listed = parse_list(malicious);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "0");
        assert!(!listed[0].uhd);
        assert!(!listed[0].high_speed);

        let good = Direct {
            camera_id: "0".into(),
            label: "Main".into(),
            fps: 30,
            high_speed: false,
            front: false,
            sensor: 90,
        };
        assert!(good.options(0, 1920).is_ok());

        let bad = Direct {
            camera_id: "0;id".into(),
            ..good
        };
        assert!(bad.options(0, 1920).is_err());
    }
}
