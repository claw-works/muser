//! 四角转圈（`vector`）：几层各占一个角，一个点在中间走，离哪个角近就多听到哪一层。
//! 点跟着曲子走，不分哪个音：几层的比例在每一刻都是一样的，和弦里的音一起变。

use serde::{Deserialize, Serialize};

use crate::drift::Path;

/// 点怎么走：转圈、八字、一个角一个角地跳、随机漫步、混沌。
pub const PATHS: &[&str] = &["circle", "eight", "step", "wander", "chaos"];
/// 从一头跳到另一头最快用几秒（不然"咔"）。
const HOP: f64 = 0.008;

/// 第 1 … 4 层在左上、右上、右下、左下；三层的时候第 3 层占整个下边；两层就是左右。
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Vector {
    pub path: String,
    /// 一秒几圈；写了 `beats` 就是几拍一圈。
    pub rate: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beats: Option<f64>,
    /// 绕着哪里走（0 左 / 上 … 1 右 / 下），走多远（1 = 一直到角上）。
    pub x: f64,
    pub y: f64,
    pub depth: f64,
}

impl Default for Vector {
    fn default() -> Self {
        Self { path: "circle".into(), rate: 0.125, beats: None, x: 0.5, y: 0.5, depth: 1.0 }
    }
}

impl Vector {
    pub fn check(&self, layers: usize) -> Result<(), String> {
        if layers < 2 {
            return Err("needs two layers or more".into());
        }
        if !PATHS.contains(&self.path.as_str()) {
            return Err(format!("path is one of {}", PATHS.join(", ")));
        }
        for (k, v) in [("x", self.x), ("y", self.y), ("depth", self.depth)] {
            if !(0.0..=1.0).contains(&v) {
                return Err(format!("{k} is 0 … 1"));
            }
        }
        if !(0.0..=40.0).contains(&self.rate) || self.beats.is_some_and(|b| !(0.01..=1000.0).contains(&b)) {
            return Err("rate is 0 … 40 rounds a second; beats is 0.01 … 1000 to a round".into());
        }
        Ok(())
    }
}

pub struct VectorState {
    ph: f64,
    paths: [Path; 2],
    at: Option<[f64; 2]>,
}

impl Default for VectorState {
    fn default() -> Self {
        Self { ph: 0.0, paths: [Path::new(0.37, 0), Path::new(0.37, 1)], at: None }
    }
}

impl VectorState {
    /// 点现在在哪（横、竖）。
    pub fn point(&self) -> [f64; 2] {
        self.at.unwrap_or([0.5; 2])
    }

    /// 绕着 `at`（横、竖、走多远）走 `dt` 秒，返回每层多响（等功率：平方加起来是 1）。
    pub fn step(&mut self, v: &Vector, [x, y, depth]: [f64; 3], layers: usize, bpm: f64, dt: f64) -> [f32; 4] {
        let rate = v.beats.map_or(v.rate, |b| bpm / 60.0 / b);
        let wave = |ph: f64| 0.5 + 0.5 * (std::f64::consts::TAU * ph).cos();
        let ph = self.ph;
        let raw = match v.path.as_str() {
            "eight" => [wave(ph), wave(2.0 * ph - 0.25)],
            "step" => [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]][((ph * layers as f64) as usize).min(layers - 1)],
            "wander" => [0, 1].map(|i| self.paths[i].wander(2.0 * rate * dt)),
            "chaos" => {
                let h = 3.2 * rate * dt;
                let n = (h / 0.01).ceil().max(1.0);
                [0, 1].map(|i| (0..n as usize).map(|_| self.paths[i].whirl(h / n)).last().unwrap_or(0.5))
            }
            _ => [wave(ph), wave(ph - 0.25)],
        };
        self.ph = (ph + rate * dt).fract();
        let want = [x + depth * (raw[0] - 0.5), y + depth * (raw[1] - 0.5)].map(|p| p.clamp(0.0, 1.0));
        let was = self.at.unwrap_or(want);
        let most = dt / HOP;
        let now = [0, 1].map(|i| was[i] + (want[i] - was[i]).clamp(-most, most));
        self.at = Some(now);
        let [(sx, cx), (sy, cy)] = now.map(|p| (p * std::f64::consts::FRAC_PI_2).sin_cos());
        match layers {
            2 => [cx, sx, 0.0, 0.0],
            3 => [cx * cy, sx * cy, sy, 0.0],
            _ => [cx * cy, sx * cy, sx * sy, cx * sy],
        }
        .map(|g| g as f32)
    }
}
