use std::env;
use std::fs::{self, File, OpenOptions};
use std::num::NonZeroU32;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use image::imageops::FilterType;
use softbuffer::{Context, Surface};
use winit::event::{ElementState, Event, KeyEvent, MouseButton, WindowEvent};
use winit::event_loop::{ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Icon, Window, WindowBuilder};

const FISH_IDS: [&str; 6] = ["pesce1", "pesce2", "pesce3", "pesce4", "pesce5", "pesce6"];
const MAX_PER_FISH: usize = 6;
const MAX_TOTAL_FISH: usize = 18;
const SCREENSAVER_MINUTES_OPTIONS: [u32; 7] = [0, 1, 2, 3, 5, 10, 15];
const SCREENSAVER_SCRIPT_PATH: &str = "/usr/local/bin/marine-aquarium-screensaver.sh";
const AQUARIUM_BIN_PATH: &str = "/usr/local/bin/marine_aquarium";
const APP_VERSION: &str = "1.1.0";
const DONATION_URL: &str = "https://www.andrealinux.it/donazioni/";
const EMBEDDED_ICON_BYTES: &[u8] = include_bytes!("../../assets/Marine-acquarium.png");

const KDE_LAUNCH_SCRIPT_CONTENT: &str = r#"#!/usr/bin/env bash
set -u

BIN="/usr/local/bin/marine_aquarium"
CFG_FILE="${XDG_CONFIG_HOME:-$HOME/.config}/marine_aquarium/acquario.txt"

screensaver_enabled="si"
if [ -r "$CFG_FILE" ]; then
  while IFS='=' read -r raw_key raw_val; do
    key=$(printf '%s' "$raw_key" | tr -d '[:space:]' | tr '[:upper:]' '[:lower:]')
    val=$(printf '%s' "$raw_val" | sed 's/#.*$//' | xargs 2>/dev/null || true)
    val_low=$(printf '%s' "$val" | tr '[:upper:]' '[:lower:]')
    if [ "$key" = "screensaver" ]; then
      case "$val_low" in
        si|s|yes|y|true|1|on) screensaver_enabled="si" ;;
        no|n|false|0|off) screensaver_enabled="no" ;;
      esac
    fi
  done < "$CFG_FILE"
fi

[ "$screensaver_enabled" = "si" ] || exit 0
pgrep -x "marine_aquarium" >/dev/null 2>&1 && exit 0
[ -x "$BIN" ] && "$BIN" >/dev/null 2>&1 &
"#;

const SCREENSAVER_SCRIPT_CONTENT: &str = r#"#!/usr/bin/env bash
set -u

BIN="/usr/local/bin/marine_aquarium"
CFG_FILE="${XDG_CONFIG_HOME:-$HOME/.config}/marine_aquarium/acquario.txt"
LOCK_FILE="/tmp/marine-aquarium-screensaver-${UID:-$(id -u)}.lock"

exec 9>"$LOCK_FILE" || exit 1
flock -n 9 || exit 0

IDLE_MS=""
DBUS_MULT=""
DBUS_PREV_RAW=""
DBUS_PREV_T=0
WAITING_FOR_ACTIVITY="no"

now_ms() {
  echo $(( $(date +%s%N) / 1000000 ))
}

read_config() {
  screensaver_enabled="si"
  screensaver_minuti=3
  disattiva_altri="si"

  if [ -r "$CFG_FILE" ]; then
    while IFS='=' read -r raw_key raw_val; do
      key=$(printf '%s' "$raw_key" | tr -d '[:space:]' | tr '[:upper:]' '[:lower:]')
      val=$(printf '%s' "$raw_val" | sed 's/#.*$//' | xargs 2>/dev/null || true)
      val_low=$(printf '%s' "$val" | tr '[:upper:]' '[:lower:]')

      case "$key" in
        screensaver)
          case "$val_low" in
            si|s|yes|y|true|1|on) screensaver_enabled="si" ;;
            no|n|false|0|off) screensaver_enabled="no" ;;
          esac
          ;;
        screensaver_minuti)
          if [[ "$val" =~ ^[0-9]+$ ]]; then
            screensaver_minuti="$val"
          fi
          ;;
        disattiva_altri_screensaver)
          case "$val_low" in
            si|s|yes|y|true|1|on) disattiva_altri="si" ;;
            no|n|false|0|off) disattiva_altri="no" ;;
          esac
          ;;
      esac
    done < "$CFG_FILE"
  fi
}

suppress_other_savers() {
  for p in xscreensaver mate-screensaver xfce4-screensaver cinnamon-screensaver kscreenlocker_greet; do
    pkill -x "$p" >/dev/null 2>&1 || true
  done
  if [ -n "${DISPLAY:-}" ] && command -v xset >/dev/null 2>&1; then
    xset s off >/dev/null 2>&1 || true
  fi
}

# Ogni funzione idle_* imposta IDLE_MS (millisecondi) e ritorna 0 solo se il valore e' affidabile.
# Non si usa $(...) perche' le variabili di calibrazione devono sopravvivere tra una chiamata e l'altra.

# X11 (MATE, XFCE, Cinnamon, LXQt, i3, Openbox, ecc.): restituisce millisecondi.
idle_xprintidle() {
  IDLE_MS=""
  if [ -n "${DISPLAY:-}" ] && command -v xprintidle >/dev/null 2>&1; then
    local val
    val=$(xprintidle 2>/dev/null || true)
    if [[ "$val" =~ ^[0-9]+$ ]]; then
      IDLE_MS="$val"
      return 0
    fi
  fi
  return 1
}

# GNOME/Mutter (Wayland e X11): restituisce millisecondi.
idle_mutter() {
  IDLE_MS=""
  command -v gdbus >/dev/null 2>&1 || return 1
  local raw num
  raw=$(gdbus call --session \
    --dest org.gnome.Mutter.IdleMonitor \
    --object-path /org/gnome/Mutter/IdleMonitor/Core \
    --method org.gnome.Mutter.IdleMonitor.GetIdletime 2>/dev/null) || return 1
  num=$(printf '%s' "$raw" | grep -oE 'uint(32|64) [0-9]+' | grep -oE '[0-9]+$' | head -n1)
  if [[ "$num" =~ ^[0-9]+$ ]]; then
    IDLE_MS="$num"
    return 0
  fi
  return 1
}

# org.freedesktop.ScreenSaver.GetSessionIdleTime (ambienti compatibili D-Bus).
# L'unita' (ms o secondi) viene calibrata misurando la crescita reale rispetto al tempo trascorso.
# Finche' la fonte non e' calibrata e coerente NON e' considerata affidabile (ritorna 1).
idle_dbus_screensaver() {
  IDLE_MS=""
  command -v gdbus >/dev/null 2>&1 || return 1
  local raw num t elapsed delta
  raw=$(gdbus call --session \
    --dest org.freedesktop.ScreenSaver \
    --object-path /org/freedesktop/ScreenSaver \
    --method org.freedesktop.ScreenSaver.GetSessionIdleTime 2>/dev/null) || return 1
  num=$(printf '%s' "$raw" | grep -oE 'uint(32|64) [0-9]+' | grep -oE '[0-9]+$' | head -n1)
  [[ "$num" =~ ^[0-9]+$ ]] || return 1
  t=$(now_ms)

  if [ -z "$DBUS_MULT" ]; then
    if [ -z "$DBUS_PREV_RAW" ] || [ "$num" -lt "$DBUS_PREV_RAW" ]; then
      DBUS_PREV_RAW="$num"
      DBUS_PREV_T="$t"
      return 1
    fi
    elapsed=$(( t - DBUS_PREV_T ))
    if [ "$elapsed" -lt 2000 ]; then
      return 1
    fi
    delta=$(( num - DBUS_PREV_RAW ))
    if [ $(( delta * 10 )) -ge $(( elapsed * 7 )) ] && [ $(( delta * 10 )) -le $(( elapsed * 13 )) ]; then
      DBUS_MULT=1
    elif [ $(( delta * 10000 )) -ge $(( elapsed * 7 )) ] && [ $(( delta * 10000 )) -le $(( elapsed * 13 )) ]; then
      DBUS_MULT=1000
    else
      DBUS_PREV_RAW="$num"
      DBUS_PREV_T="$t"
      return 1
    fi
  fi

  IDLE_MS=$(( num * DBUS_MULT ))
  return 0
}

is_wayland() {
  [ "${XDG_SESSION_TYPE:-}" = "wayland" ] || [ -n "${WAYLAND_DISPLAY:-}" ]
}

aquarium_running() {
  pgrep -fx "$BIN" >/dev/null 2>&1 || pgrep -x "marine_aquarium" >/dev/null 2>&1
}

# Restituisce 0 solo quando una fonte affidabile e' disponibile; altrimenti 1 (mai falsi positivi).
get_idle_ms() {
  if is_wayland; then
    idle_mutter && return 0
    idle_dbus_screensaver && return 0
    IDLE_MS=""
    return 1
  fi
  idle_xprintidle && return 0
  idle_mutter && return 0
  idle_dbus_screensaver && return 0
  IDLE_MS=""
  return 1
}

activity_detected_while_running() {
  if get_idle_ms && [ "$IDLE_MS" -lt 1500 ]; then
    return 0
  fi
  return 1
}

refresh_activity_cooldown() {
  if [ "$WAITING_FOR_ACTIVITY" = "yes" ]; then
    if get_idle_ms && [ "$IDLE_MS" -lt 2000 ]; then
      WAITING_FOR_ACTIVITY="no"
    fi
  fi
}

HELPER_PID=""
HELPER_MS=""
WL_SUPPORTED="si"
WL_FAILS=0

stop_helper() {
  if [ -n "$HELPER_PID" ]; then
    kill "$HELPER_PID" 2>/dev/null || true
    wait "$HELPER_PID" 2>/dev/null || true
  fi
  HELPER_PID=""
  HELPER_MS=""
}

# Wayland: l'inattivita' e' misurata dal compositor (protocollo ext-idle-notify-v1),
# tramite "marine_aquarium --wait-idle <ms>" che termina con 0 quando l'utente e' inattivo.
wayland_cycle() {
  local ms rc
  ms=$((screensaver_minuti * 60 * 1000))

  if [ -n "$HELPER_PID" ] && [ "$HELPER_MS" != "$ms" ]; then
    stop_helper
  fi

  if aquarium_running; then
    stop_helper
    WAITING_FOR_ACTIVITY="yes"
    return 0
  fi

  if [ "$WAITING_FOR_ACTIVITY" = "yes" ]; then
    stop_helper
    return 0
  fi

  if [ -z "$HELPER_PID" ]; then
    "$BIN" --wait-idle "$ms" >/dev/null 2>&1 &
    HELPER_PID=$!
    HELPER_MS="$ms"
    return 0
  fi

  if kill -0 "$HELPER_PID" 2>/dev/null; then
    return 0
  fi

  rc=0
  wait "$HELPER_PID" 2>/dev/null || rc=$?
  HELPER_PID=""
  HELPER_MS=""

  case "$rc" in
    0)
      WL_FAILS=0
      if ! aquarium_running && [ "$WAITING_FOR_ACTIVITY" = "no" ]; then
        WAITING_FOR_ACTIVITY="yes"
        "$BIN" >/dev/null 2>&1 &
        APP_PID=$!
        wait "$APP_PID" 2>/dev/null || true
        WAITING_FOR_ACTIVITY="no"
        sleep 0.5
      fi
      ;;
    2)
      WL_SUPPORTED="no"
      ;;
    *)
      WL_FAILS=$((WL_FAILS + 1))
      if [ "$WL_FAILS" -ge 3 ]; then
        WL_SUPPORTED="no"
      fi
      ;;
  esac
  return 0
}

# X11 (MATE, XFCE, Cinnamon, ecc.) e fallback D-Bus calibrato
legacy_cycle() {
  local idle_target_ms
  idle_target_ms=$((screensaver_minuti * 60 * 1000))
  if aquarium_running; then
    WAITING_FOR_ACTIVITY="yes"
    return 0
  fi
  if [ "$WAITING_FOR_ACTIVITY" = "yes" ]; then
    return 0
  fi
  if get_idle_ms && [ "$IDLE_MS" -ge "$idle_target_ms" ] && [ -x "$BIN" ]; then
    if aquarium_running; then
      return 0
    fi
    WAITING_FOR_ACTIVITY="yes"
    "$BIN" >/dev/null 2>&1 &
    APP_PID=$!
    sleep 2

    while kill -0 "$APP_PID" 2>/dev/null; do
      if activity_detected_while_running; then
        kill "$APP_PID" 2>/dev/null || true
        sleep 0.2
        kill -9 "$APP_PID" 2>/dev/null || true
        break
      fi
      sleep 0.4
    done
    wait "$APP_PID" 2>/dev/null || true
    WAITING_FOR_ACTIVITY="no"
    sleep 0.5
  fi
}

while true; do
  read_config
  refresh_activity_cooldown

  if [ "$screensaver_enabled" = "si" ] && [ "$screensaver_minuti" -gt 0 ]; then
    if [ "$disattiva_altri" = "si" ]; then
      suppress_other_savers
    fi

    if is_wayland && [ "$WL_SUPPORTED" = "si" ] && [ -x "$BIN" ]; then
      wayland_cycle
    else
      stop_helper
      legacy_cycle
    fi
  else
    WAITING_FOR_ACTIVITY="no"
    stop_helper
  fi

  sleep 5
done
"#;

struct BgItem {
    id: &'static str,
    name_it: &'static str,
    name_en: &'static str,
    bytes: &'static [u8],
}

const BACKGROUNDS: &[BgItem] = &[
    BgItem {
        id: "default",
        name_it: "1. Acquario classico",
        name_en: "1. Classic aquarium",
        bytes: include_bytes!("../../assets/sfondo.jpg"),
    },
    BgItem {
        id: "coralli",
        name_it: "2. Barriera corallina",
        name_en: "2. Coral reef",
        bytes: include_bytes!("../../assets/sfondo_coralli.jpg"),
    },
    BgItem {
        id: "abisso",
        name_it: "3. Fondale profondo",
        name_en: "3. Deep sea",
        bytes: include_bytes!("../../assets/sfondo_abisso.jpg"),
    },
    BgItem {
        id: "tropicale",
        name_it: "4. Laguna tropicale",
        name_en: "4. Tropical lagoon",
        bytes: include_bytes!("../../assets/sfondo_tropicale.jpg"),
    },
    BgItem {
        id: "relitto",
        name_it: "5. Relitto sommerso",
        name_en: "5. Sunken wreck",
        bytes: include_bytes!("../../assets/sfondo_relitto.jpg"),
    },
];

// 0 = NO (0), 1 = POCHE (16), 2 = NORMALI (36), 3 = TANTE (64)
struct AquariumSetup {
    polpo: bool,
    fish_counts: [usize; 6],
    bubble_level: usize,
    bubble_speed_level: usize,
    screensaver_enabled: bool,
    screensaver_minutes: u32,
    disable_other_savers: bool,
}

impl Default for AquariumSetup {
    fn default() -> Self {
        Self {
            polpo: true,
            fish_counts: [2, 2, 1, 1, 1, 1],
            bubble_level: 2,
            bubble_speed_level: 1,
            screensaver_enabled: true,
            screensaver_minutes: 3,
            disable_other_savers: true,
        }
    }
}

impl AquariumSetup {
    fn total_fish(&self) -> usize {
        self.fish_counts.iter().sum()
    }

    fn clamp_limits(&mut self) {
        for c in &mut self.fish_counts {
            *c = (*c).min(MAX_PER_FISH);
        }
        while self.total_fish() > MAX_TOTAL_FISH {
            if let Some((idx, _)) = self
                .fish_counts
                .iter()
                .enumerate()
                .max_by_key(|&(_, count)| *count)
            {
                if self.fish_counts[idx] > 0 {
                    self.fish_counts[idx] -= 1;
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        self.bubble_level = self.bubble_level.min(3);
        self.bubble_speed_level = self.bubble_speed_level.min(2);
        self.screensaver_minutes = self.screensaver_minutes.min(240);
    }

    fn try_increment_fish(&mut self, idx: usize) {
        if idx < 6 && self.fish_counts[idx] < MAX_PER_FISH && self.total_fish() < MAX_TOTAL_FISH {
            self.fish_counts[idx] += 1;
        }
    }

    fn cycle_bubbles(&mut self) {
        self.bubble_level = (self.bubble_level + 1) % 4;
    }

    fn cycle_bubble_speed(&mut self) {
        self.bubble_speed_level = (self.bubble_speed_level + 1) % 3;
    }

    fn cycle_screensaver(&mut self) {
        self.screensaver_enabled = !self.screensaver_enabled;
    }

    fn cycle_screensaver_minutes(&mut self) {
        let pos = SCREENSAVER_MINUTES_OPTIONS
            .iter()
            .position(|&m| m == self.screensaver_minutes)
            .unwrap_or(3);
        let next = (pos + 1) % SCREENSAVER_MINUTES_OPTIONS.len();
        self.screensaver_minutes = SCREENSAVER_MINUTES_OPTIONS[next];
    }

    fn cycle_disable_other_savers(&mut self) {
        self.disable_other_savers = !self.disable_other_savers;
    }

    fn bubble_config_value(&self) -> &'static str {
        match self.bubble_level {
            0 => "no",
            1 => "poche",
            3 => "tante",
            _ => "normali",
        }
    }

    fn bubble_speed_config_value(&self) -> &'static str {
        match self.bubble_speed_level {
            0 => "lente",
            2 => "veloci",
            _ => "normali",
        }
    }

    fn bubble_label(&self, is_it: bool) -> String {
        match (self.bubble_level, is_it) {
            (0, true) => "BOLLICINE: NO".to_string(),
            (0, false) => "BUBBLES: OFF".to_string(),
            (1, true) => "BOLLICINE: POCHE".to_string(),
            (1, false) => "BUBBLES: LOW".to_string(),
            (3, true) => "BOLLICINE: TANTE".to_string(),
            (3, false) => "BUBBLES: HIGH".to_string(),
            (_, true) => "BOLLICINE: NORMALI".to_string(),
            (_, false) => "BUBBLES: NORMAL".to_string(),
        }
    }

    fn bubble_speed_label(&self, is_it: bool) -> String {
        match (self.bubble_speed_level, is_it) {
            (0, true) => "VELOCITA: LENTE".to_string(),
            (0, false) => "SPEED: SLOW".to_string(),
            (2, true) => "VELOCITA: VELOCI".to_string(),
            (2, false) => "SPEED: FAST".to_string(),
            (_, true) => "VELOCITA: NORMALI".to_string(),
            (_, false) => "SPEED: NORMAL".to_string(),
        }
    }

    fn screensaver_label(&self, is_it: bool) -> String {
        match (self.screensaver_enabled, is_it) {
            (true, true) => "SAVER: SI".to_string(),
            (true, false) => "SAVER: ON".to_string(),
            (false, true) => "SAVER: NO".to_string(),
            (false, false) => "SAVER: OFF".to_string(),
        }
    }

    fn screensaver_minutes_label(&self, is_it: bool) -> String {
        if !self.screensaver_enabled || self.screensaver_minutes == 0 {
            if is_it {
                "DOPO: MAI".to_string()
            } else {
                "AFTER: OFF".to_string()
            }
        } else if is_it {
            format!("DOPO: {}M", self.screensaver_minutes)
        } else {
            format!("AFTER: {}M", self.screensaver_minutes)
        }
    }

    fn disable_others_label(&self, is_it: bool) -> String {
        match (self.disable_other_savers, is_it) {
            (true, true) => "STOP ALTRI: SI".to_string(),
            (true, false) => "STOP OTHERS: YES".to_string(),
            (false, true) => "STOP ALTRI: NO".to_string(),
            (false, false) => "STOP OTHERS: NO".to_string(),
        }
    }
}

struct Rect {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl Rect {
    fn contains(&self, px: f64, py: f64) -> bool {
        let x = px.max(0.0) as usize;
        let y = py.max(0.0) as usize;
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }
}

unsafe extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
    fn getuid() -> u32;
}

const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;

fn acquire_gui_instance_lock() -> Option<File> {
    let uid = unsafe { getuid() };
    let lock_path = format!("/tmp/marine-aquarium-scegli-sfondo-{uid}.lock");
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(lock_path)
        .ok()?;
    let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
    if rc == 0 {
        Some(file)
    } else {
        None
    }
}

fn load_embedded_icon() -> Option<Icon> {
    let img = image::load_from_memory(EMBEDDED_ICON_BYTES).ok()?;
    let rgba = img.resize_exact(256, 256, FilterType::Triangle).to_rgba8();
    let (w, h) = rgba.dimensions();
    Icon::from_rgba(rgba.into_raw(), w, h).ok()
}

fn detect_italian() -> bool {
    env::var_os("LC_ALL")
        .or_else(|| env::var_os("LANG"))
        .map(|v| v.to_string_lossy().to_ascii_lowercase().starts_with("it"))
        .unwrap_or(false)
}

fn base_config_dir() -> Option<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base)
}

fn config_dir() -> Option<PathBuf> {
    Some(base_config_dir()?.join("marine_aquarium"))
}

fn autostart_desktop_path() -> Option<PathBuf> {
    Some(
        base_config_dir()?
            .join("autostart")
            .join("marine-aquarium-screensaver.desktop"),
    )
}

fn bg_config_file_path() -> Option<PathBuf> {
    Some(config_dir()?.join("sfondo.txt"))
}

fn aquarium_config_file_path() -> Option<PathBuf> {
    Some(config_dir()?.join("acquario.txt"))
}

fn initial_index() -> usize {
    let Some(path) = bg_config_file_path() else {
        return 0;
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return 0;
    };
    let cur = raw.trim();
    BACKGROUNDS
        .iter()
        .position(|b| b.id.eq_ignore_ascii_case(cur))
        .unwrap_or(0)
}

fn load_aquarium_setup() -> AquariumSetup {
    let mut setup = AquariumSetup::default();
    let Some(path) = aquarium_config_file_path() else {
        return setup;
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return setup;
    };

    setup.fish_counts = [0; 6];
    for line in raw.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().to_ascii_lowercase();
        if key == "polpo" {
            setup.polpo = matches!(val.as_str(), "1" | "true" | "si" | "sì" | "yes" | "on");
        } else if key == "bollicine" {
            setup.bubble_level = match val.as_str() {
                "0" | "no" | "off" | "nessuna" | "none" => 0,
                "poche" | "low" | "few" => 1,
                "normali" | "normale" | "normal" | "medium" => 2,
                "tante" | "molte" | "high" | "many" => 3,
                _ => match val.parse::<usize>() {
                    Ok(0) => 0,
                    Ok(n) if n <= 20 => 1,
                    Ok(n) if n <= 45 => 2,
                    Ok(_) => 3,
                    Err(_) => 2,
                },
            };
        } else if key == "velocita_bollicine" {
            setup.bubble_speed_level = match val.as_str() {
                "lente" | "lenta" | "slow" => 0,
                "normali" | "normale" | "normal" | "medium" => 1,
                "veloci" | "veloce" | "fast" => 2,
                _ => match val.parse::<f32>() {
                    Ok(s) if s < 0.85 => 0,
                    Ok(s) if s > 1.25 => 2,
                    _ => 1,
                },
            };
        } else if key == "screensaver" {
            setup.screensaver_enabled =
                matches!(val.as_str(), "1" | "true" | "si" | "sì" | "yes" | "on");
        } else if key == "screensaver_minuti" {
            if let Ok(m) = val.parse::<u32>() {
                setup.screensaver_minutes = m.min(240);
            }
        } else if key == "disattiva_altri_screensaver" {
            setup.disable_other_savers =
                matches!(val.as_str(), "1" | "true" | "si" | "sì" | "yes" | "on");
        } else if let Some(idx) = FISH_IDS.iter().position(|&id| id == key) {
            if let Ok(n) = val.parse::<usize>() {
                setup.fish_counts[idx] = n;
            }
        }
    }
    setup.clamp_limits();
    setup
}

fn disable_other_desktop_screensavers() {
    let procs = [
        "xscreensaver",
        "mate-screensaver",
        "xfce4-screensaver",
        "cinnamon-screensaver",
        "kscreenlocker_greet",
    ];
    for p in procs {
        let _ = Command::new("pkill").arg("-x").arg(p).output();
    }

    if env::var_os("DISPLAY").is_some() {
        let _ = Command::new("xset").args(["s", "off"]).output();
    }

    let _ = Command::new("xfconf-query")
        .args(["-c", "xfce4-screensaver", "-p", "/saver/enabled", "-s", "false"])
        .output();
    let _ = Command::new("gsettings")
        .args(["set", "org.mate.screensaver", "idle-activation-enabled", "false"])
        .output();
    let _ = Command::new("gsettings")
        .args([
            "set",
            "org.cinnamon.desktop.screensaver",
            "idle-activation-enabled",
            "false",
        ])
        .output();
}

fn write_local_executable(path: &Path, content: &str) -> bool {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::write(path, content).is_ok() {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
        return path.exists();
    }
    false
}

fn sync_autostart_entry(enabled: bool, saver_exec: &Path) {
    let Some(desktop_path) = autostart_desktop_path() else {
        return;
    };
    if !enabled {
        let _ = fs::remove_file(&desktop_path);
        return;
    }
    if let Some(parent) = desktop_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let content = format!(
        "[Desktop Entry]\nType=Application\nName=Marine Aquarium Screensaver\nComment=Avvia il demone dello screensaver Marine Aquarium\nExec={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n",
        saver_exec.display()
    );
    let _ = fs::write(&desktop_path, content);
}

fn stop_daemon_and_saver() {
    let _ = Command::new("pkill")
        .args(["-f", "marine-aquarium-screensaver.sh"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = Command::new("pkill")
        .args(["-x", "marine_aquarium"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn restart_daemon_detached(script_path: &Path) {
    stop_daemon_and_saver();
    if !script_path.exists() {
        return;
    }
    let spawned = Command::new("setsid")
        .arg(script_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if spawned.is_err() {
        let _ = Command::new(script_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

fn ensure_screensaver_script_and_daemon(should_run: bool) {
    let mut local_saver_path: Option<PathBuf> = None;

    if let Some(cfg_dir) = config_dir() {
        let l_launch = cfg_dir.join("marine-aquarium-launch.sh");
        let l_saver = cfg_dir.join("marine-aquarium-screensaver.sh");
        let _ = write_local_executable(&l_launch, KDE_LAUNCH_SCRIPT_CONTENT);
        if write_local_executable(&l_saver, SCREENSAVER_SCRIPT_CONTENT) {
            local_saver_path = Some(l_saver);
        }
    }

    let active_saver: Option<PathBuf> = local_saver_path.or_else(|| {
        let sys_saver = PathBuf::from(SCREENSAVER_SCRIPT_PATH);
        if sys_saver.exists() {
            Some(sys_saver)
        } else {
            None
        }
    });

    if let Some(ref saver_exe) = active_saver {
        sync_autostart_entry(should_run, saver_exe);
    } else {
        sync_autostart_entry(false, Path::new(SCREENSAVER_SCRIPT_PATH));
    }

    if should_run {
        if let Some(ref saver_exe) = active_saver {
            restart_daemon_detached(saver_exe);
        }
    } else {
        stop_daemon_and_saver();
    }
}

fn launch_screensaver_test(selected_bg_id: &str, setup: &AquariumSetup) {
    save_background(selected_bg_id);
    save_aquarium_setup_without_daemon_restart(setup);

    let _ = Command::new("pkill").args(["-x", "marine_aquarium"]).output();

    if Path::new(AQUARIUM_BIN_PATH).exists() {
        let _ = Command::new(AQUARIUM_BIN_PATH).spawn();
    } else if let Ok(current_exe) = env::current_exe() {
        if let Some(parent) = current_exe.parent() {
            let sibling_bin = parent.join("marine_aquarium");
            if sibling_bin.exists() {
                let _ = Command::new(sibling_bin).spawn();
            }
        }
    }
}

fn open_donation_link() {
    let _ = Command::new("xdg-open").arg(DONATION_URL).spawn();
}

fn save_background(id: &str) {
    let Some(path) = bg_config_file_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, format!("{id}\n"));
}

fn build_config_text(setup: &AquariumSetup) -> (AquariumSetup, String) {
    let mut safe_setup = AquariumSetup {
        polpo: setup.polpo,
        fish_counts: setup.fish_counts,
        bubble_level: setup.bubble_level,
        bubble_speed_level: setup.bubble_speed_level,
        screensaver_enabled: setup.screensaver_enabled,
        screensaver_minutes: setup.screensaver_minutes,
        disable_other_savers: setup.disable_other_savers,
    };
    safe_setup.clamp_limits();

    let mut out = String::new();
    out.push_str(&format!("polpo = {}\n", safe_setup.polpo));
    out.push_str(&format!(
        "bollicine = {}\n",
        safe_setup.bubble_config_value()
    ));
    out.push_str(&format!(
        "velocita_bollicine = {}\n",
        safe_setup.bubble_speed_config_value()
    ));
    out.push_str(&format!(
        "screensaver = {}\n",
        if safe_setup.screensaver_enabled {
            "si"
        } else {
            "no"
        }
    ));
    out.push_str(&format!(
        "screensaver_minuti = {}\n",
        safe_setup.screensaver_minutes
    ));
    out.push_str(&format!(
        "disattiva_altri_screensaver = {}\n",
        if safe_setup.disable_other_savers {
            "si"
        } else {
            "no"
        }
    ));
    for (i, id) in FISH_IDS.iter().enumerate() {
        out.push_str(&format!("{id} = {}\n", safe_setup.fish_counts[i]));
    }
    (safe_setup, out)
}

fn save_aquarium_setup_without_daemon_restart(setup: &AquariumSetup) {
    let Some(path) = aquarium_config_file_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let (_safe_setup, out) = build_config_text(setup);
    let _ = fs::write(path, out);
}

fn save_aquarium_setup(setup: &AquariumSetup) {
    let Some(path) = aquarium_config_file_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let (safe_setup, out) = build_config_text(setup);
    let _ = fs::write(path, out);

    if safe_setup.disable_other_savers {
        disable_other_desktop_screensavers();
    }

    let should_run = safe_setup.screensaver_enabled && safe_setup.screensaver_minutes > 0;
    ensure_screensaver_script_and_daemon(should_run);
}

fn split_two_lines(label: &str) -> (String, Option<String>) {
    if let Some((prefix, rest)) = label.split_once(". ") {
        let mut words = rest.split_whitespace();
        if let Some(first_word) = words.next() {
            let second_part: String = words.collect::<Vec<_>>().join(" ");
            if !second_part.is_empty() {
                return (format!("{prefix}. {first_word}"), Some(second_part));
            }
        }
    }
    if let Some((a, b)) = label.split_once(' ') {
        if !b.trim().is_empty() {
            return (a.to_string(), Some(b.trim().to_string()));
        }
    }
    (label.to_string(), None)
}

fn fill_rect(buf: &mut [u32], w: usize, h: usize, r: &Rect, color: u32) {
    let sx0 = r.x0.min(w);
    let sx1 = r.x1.min(w);
    let sy0 = r.y0.min(h);
    let sy1 = r.y1.min(h);
    for y in sy0..sy1 {
        let row = y * w;
        for x in sx0..sx1 {
            buf[row + x] = color;
        }
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10011, 0b10101, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        '/' => [0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b00000, 0b00000],
        ':' => [0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b01100, 0b00000],
        _ => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
    }
}

fn draw_text_clipped(
    buf: &mut [u32],
    w: usize,
    h: usize,
    x: usize,
    y: usize,
    scale: usize,
    max_x: usize,
    text: &str,
    color: u32,
) {
    let mut cx = x;
    let limit_x = max_x.min(w);
    for ch in text.chars() {
        let char_w = 5 * scale;
        if cx + char_w > limit_x {
            break;
        }
        let rows = glyph_5x7(ch);
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits & (1 << (4 - rx))) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let px = cx + rx * scale + sx;
                            let py = y + ry * scale + sy;
                            if px < limit_x && py < h {
                                buf[py * w + px] = color;
                            }
                        }
                    }
                }
            }
        }
        cx += 6 * scale;
    }
}

fn draw_text(
    buf: &mut [u32],
    w: usize,
    h: usize,
    x: usize,
    y: usize,
    scale: usize,
    text: &str,
    color: u32,
) {
    draw_text_clipped(buf, w, h, x, y, scale, w, text, color);
}

fn text_width(text: &str, scale: usize) -> usize {
    let len = text.chars().count();
    if len == 0 {
        0
    } else {
        len * 6 * scale - scale
    }
}

struct FishStepperRects {
    box_rect: Rect,
    minus: Rect,
    plus: Rect,
}

struct UiLayout {
    row_rects: Vec<Rect>,
    polpo_rect: Rect,
    bubbles_rect: Rect,
    bubble_speed_rect: Rect,
    screensaver_rect: Rect,
    saver_minutes_rect: Rect,
    disable_others_rect: Rect,
    fish_rects: [FishStepperRects; 6],
    about_rect: Rect,
    test_saver_rect: Rect,
    apply_rect: Rect,
    lang_rect: Rect,
    preview_rect: Rect,
}

fn compute_layout(width: u32, height: u32) -> UiLayout {
    let w = width as usize;
    let h = height as usize;
    let count = BACKGROUNDS.len().max(1);

    let list_w = (w / 4).clamp(220, w.saturating_sub(360).max(180));
    let top_pad = 14usize;
    let bot_pad = 14usize;
    let gap = 8usize;
    let avail_list_h = h.saturating_sub(top_pad + bot_pad);
    let row_h = ((avail_list_h.saturating_sub(gap * (count - 1))) / count).max(38);

    let mut row_rects = Vec::with_capacity(count);
    for i in 0..count {
        let y0 = top_pad + i * (row_h + gap);
        let y1 = (y0 + row_h).min(h.saturating_sub(bot_pad).max(y0));
        row_rects.push(Rect {
            x0: 14,
            y0,
            x1: list_w.saturating_sub(14),
            y1,
        });
    }

    let btn_w = 136usize;
    let btn_h = 36usize;
    let apply_rect = Rect {
        x0: w.saturating_sub(btn_w + 18),
        y0: h.saturating_sub(btn_h + 14),
        x1: w.saturating_sub(18),
        y1: h.saturating_sub(14),
    };

    let test_w = 152usize;
    let test_saver_rect = Rect {
        x0: apply_rect.x0.saturating_sub(test_w + 10),
        y0: apply_rect.y0,
        x1: apply_rect.x0.saturating_sub(10),
        y1: apply_rect.y1,
    };

    let about_w = 104usize;
    let about_rect = Rect {
        x0: test_saver_rect.x0.saturating_sub(about_w + 10),
        y0: apply_rect.y0,
        x1: test_saver_rect.x0.saturating_sub(10),
        y1: apply_rect.y1,
    };

    let lang_w = 84usize;
    let lang_rect = Rect {
        x0: about_rect.x0.saturating_sub(lang_w + 10),
        y0: apply_rect.y0,
        x1: about_rect.x0.saturating_sub(10),
        y1: apply_rect.y1,
    };

    let right_x0 = list_w + 16;
    let right_w = w.saturating_sub(right_x0 + 18).max(160);

    let controls_h = 184usize;
    let controls_top = apply_rect.y0.saturating_sub(controls_h + 12);
    let preview_rect = Rect {
        x0: right_x0,
        y0: 36,
        x1: right_x0 + right_w,
        y1: controls_top.saturating_sub(10).max(46),
    };

    let polpo_rect = Rect {
        x0: right_x0,
        y0: controls_top,
        x1: right_x0 + 185.min(right_w),
        y1: controls_top + 28,
    };

    let fish_top = controls_top + 36;
    let cell_gap_x = 10usize;
    let cell_gap_y = 8usize;
    let cell_w = ((right_w.saturating_sub(cell_gap_x * 2)) / 3).max(115);
    let cell_h = 30usize;
    let btn_box_w = 24usize;

    let mut fish_rects_vec = Vec::with_capacity(6);
    for idx in 0..6 {
        let col = idx % 3;
        let row = idx / 3;
        let cx0 = right_x0 + col * (cell_w + cell_gap_x);
        let cy0 = fish_top + row * (cell_h + cell_gap_y);
        let cy1 = cy0 + cell_h;
        let x_end = cx0 + cell_w;
        fish_rects_vec.push(FishStepperRects {
            box_rect: Rect {
                x0: cx0,
                y0: cy0 + 2,
                x1: x_end,
                y1: cy1.saturating_sub(2),
            },
            plus: Rect {
                x0: x_end.saturating_sub(btn_box_w + 2),
                y0: cy0 + 2,
                x1: x_end,
                y1: cy1.saturating_sub(2),
            },
            minus: Rect {
                x0: x_end.saturating_sub(btn_box_w * 2 + 6),
                y0: cy0 + 2,
                x1: x_end.saturating_sub(btn_box_w + 6),
                y1: cy1.saturating_sub(2),
            },
        });
    }

    let fish_rects: [FishStepperRects; 6] = fish_rects_vec
        .try_into()
        .unwrap_or_else(|_| unreachable!());

    let bub_top = fish_top + 2 * (cell_h + cell_gap_y) + 2;
    let bub_w = ((right_w.saturating_sub(12)) / 2).max(140);
    let bubbles_rect = Rect {
        x0: right_x0,
        y0: bub_top,
        x1: right_x0 + bub_w,
        y1: bub_top + 28,
    };
    let bubble_speed_rect = Rect {
        x0: bubbles_rect.x1 + 12,
        y0: bub_top,
        x1: (bubbles_rect.x1 + 12 + bub_w).min(right_x0 + right_w),
        y1: bub_top + 28,
    };

    let sav_top = bub_top + 36;
    let sav_w = ((right_w.saturating_sub(24)) / 3).max(115);
    let screensaver_rect = Rect {
        x0: right_x0,
        y0: sav_top,
        x1: right_x0 + sav_w,
        y1: sav_top + 28,
    };
    let saver_minutes_rect = Rect {
        x0: screensaver_rect.x1 + 12,
        y0: sav_top,
        x1: (screensaver_rect.x1 + 12 + sav_w).min(right_x0 + right_w),
        y1: sav_top + 28,
    };
    let disable_others_rect = Rect {
        x0: saver_minutes_rect.x1 + 12,
        y0: sav_top,
        x1: right_x0 + right_w,
        y1: sav_top + 28,
    };

    UiLayout {
        row_rects,
        polpo_rect,
        bubbles_rect,
        bubble_speed_rect,
        screensaver_rect,
        saver_minutes_rect,
        disable_others_rect,
        fish_rects,
        about_rect,
        test_saver_rect,
        apply_rect,
        lang_rect,
        preview_rect,
    }
}

struct AboutLayout {
    donate_rect: Rect,
    close_rect: Rect,
}

fn compute_about_layout(width: u32, height: u32) -> AboutLayout {
    let w = width as usize;
    let h = height as usize;
    let btn_h = 36usize;
    let y0 = h.saturating_sub(btn_h + 18);
    let y1 = h.saturating_sub(18);
    let donate_rect = Rect {
        x0: 24,
        y0,
        x1: 24 + 160.min(w.saturating_sub(48) / 2),
        y1,
    };
    let close_rect = Rect {
        x0: w.saturating_sub(144),
        y0,
        x1: w.saturating_sub(24),
        y1,
    };
    AboutLayout {
        donate_rect,
        close_rect,
    }
}

fn draw_about_window(
    surface: &mut Surface<Arc<Window>, Arc<Window>>,
    width: u32,
    height: u32,
    is_it: bool,
) {
    let (Some(nw), Some(nh)) = (NonZeroU32::new(width), NonZeroU32::new(height)) else {
        return;
    };
    let _ = surface.resize(nw, nh);
    let Ok(mut buffer) = surface.buffer_mut() else {
        return;
    };

    let w = width as usize;
    let h = height as usize;
    let layout = compute_about_layout(width, height);

    buffer.fill(0x000A1624);
    fill_rect(
        &mut buffer,
        w,
        h,
        &Rect {
            x0: 14,
            y0: 14,
            x1: w.saturating_sub(14),
            y1: h.saturating_sub(14),
        },
        0x00102236,
    );
    fill_rect(
        &mut buffer,
        w,
        h,
        &Rect {
            x0: 14,
            y0: 14,
            x1: w.saturating_sub(14),
            y1: 20,
        },
        0x004CC9F0,
    );

    let author_header = "ANDREA LINUX";
    let author_w = text_width(author_header, 2);
    let author_x = w.saturating_sub(author_w) / 2;
    draw_text_clipped(
        &mut buffer,
        w,
        h,
        author_x,
        30,
        2,
        w.saturating_sub(20),
        author_header,
        0x004CC9F0,
    );

    let title = "MARINE AQUARIUM SCREENSAVER";
    draw_text_clipped(&mut buffer, w, h, 28, 60, 2, w.saturating_sub(28), title, 0x00F0F8FF);

    let ver = format!("VERSIONE: {APP_VERSION}");
    draw_text_clipped(&mut buffer, w, h, 28, 86, 2, w.saturating_sub(28), &ver, 0x00A9D6E5);

    let lines: [&str; 3] = if is_it {
        [
            "ACQUARIO ANIMATO E SCREENSAVER NATIVO PER LINUX.",
            "CONFIGURA SFONDI, PESCI, POLPO, BOLLICINE E TEMPI.",
            "WEB: WWW.ANDREALINUX.IT/DONAZIONI/",
        ]
    } else {
        [
            "NATIVE ANIMATED AQUARIUM AND SCREENSAVER FOR LINUX.",
            "CONFIGURE BACKGROUNDS, FISH, OCTOPUS, BUBBLES AND TIMERS.",
            "WEB: WWW.ANDREALINUX.IT/DONAZIONI/",
        ]
    };

    let mut ty = 116usize;
    for line in lines {
        draw_text_clipped(&mut buffer, w, h, 28, ty, 2, w.saturating_sub(28), line, 0x00D8EBF8);
        ty += 24;
    }

    fill_rect(&mut buffer, w, h, &layout.donate_rect, 0x00D97706);
    let donate_label = if is_it { "DONA" } else { "DONATE" };
    draw_text_clipped(
        &mut buffer,
        w,
        h,
        layout.donate_rect.x0 + 20,
        layout.donate_rect.y0 + 11,
        2,
        layout.donate_rect.x1.saturating_sub(8),
        donate_label,
        0x00FFFFFF,
    );

    fill_rect(&mut buffer, w, h, &layout.close_rect, 0x0026466D);
    let close_label = if is_it { "CHIUDI" } else { "CLOSE" };
    draw_text_clipped(
        &mut buffer,
        w,
        h,
        layout.close_rect.x0 + 22,
        layout.close_rect.y0 + 11,
        2,
        layout.close_rect.x1.saturating_sub(8),
        close_label,
        0x00FFFFFF,
    );

    let _ = buffer.present();
}

fn draw_window(
    surface: &mut Surface<Arc<Window>, Arc<Window>>,
    width: u32,
    height: u32,
    selected: usize,
    setup: &AquariumSetup,
    is_it: bool,
) {
    let (Some(nw), Some(nh)) = (NonZeroU32::new(width), NonZeroU32::new(height)) else {
        return;
    };
    let _ = surface.resize(nw, nh);
    let Ok(mut buffer) = surface.buffer_mut() else {
        return;
    };

    let w = width as usize;
    let h = height as usize;
    let layout = compute_layout(width, height);
    let list_w = layout.row_rects[0].x1 + 14;

    buffer.fill(0x000A1624);
    fill_rect(
        &mut buffer,
        w,
        h,
        &Rect {
            x0: 0,
            y0: 0,
            x1: list_w,
            y1: h,
        },
        0x00102236,
    );
    fill_rect(
        &mut buffer,
        w,
        h,
        &Rect {
            x0: list_w.saturating_sub(2),
            y0: 0,
            x1: list_w,
            y1: h,
        },
        0x00234466,
    );

    let top_header = "MARINE AQUARIUM SCREENSAVER";
    let header_w = text_width(top_header, 2);
    let right_center_x = list_w + w.saturating_sub(list_w) / 2;
    let header_x = right_center_x.saturating_sub(header_w / 2).max(list_w + 10);
    draw_text_clipped(
        &mut buffer,
        w,
        h,
        header_x,
        12,
        2,
        w.saturating_sub(14),
        top_header,
        0x004CC9F0,
    );

    for (i, item) in BACKGROUNDS.iter().enumerate() {
        let r = &layout.row_rects[i];
        let active = i == selected;
        fill_rect(
            &mut buffer,
            w,
            h,
            r,
            if active { 0x001D5B8C } else { 0x0017314D },
        );
        if active {
            fill_rect(
                &mut buffer,
                w,
                h,
                &Rect {
                    x0: r.x0,
                    y0: r.y0,
                    x1: r.x0 + 6,
                    y1: r.y1,
                },
                0x004CC9F0,
            );
        }

        let label = if is_it { item.name_it } else { item.name_en };
        let rh = r.y1.saturating_sub(r.y0);
        let (line1, line2_opt) = split_two_lines(label);

        if let Some(line2) = line2_opt {
            let total_text_h = 32usize;
            let ty1 = r.y0 + rh.saturating_sub(total_text_h) / 2;
            let ty2 = ty1 + 18;
            draw_text_clipped(
                &mut buffer,
                w,
                h,
                r.x0 + 16,
                ty1,
                2,
                r.x1.saturating_sub(10),
                &line1,
                0x00F0F8FF,
            );
            draw_text_clipped(
                &mut buffer,
                w,
                h,
                r.x0 + 16,
                ty2,
                2,
                r.x1.saturating_sub(10),
                &line2,
                0x00F0F8FF,
            );
        } else {
            let ty = r.y0 + rh.saturating_sub(14) / 2;
            draw_text_clipped(
                &mut buffer,
                w,
                h,
                r.x0 + 16,
                ty,
                2,
                r.x1.saturating_sub(10),
                &line1,
                0x00F0F8FF,
            );
        }
    }

    let pr = &layout.preview_rect;
    let avail_w = pr.x1.saturating_sub(pr.x0 + 8).max(1) as u32;
    let avail_h = pr.y1.saturating_sub(pr.y0 + 8).max(1) as u32;

    if let Ok(img) = image::load_from_memory(BACKGROUNDS[selected].bytes) {
        let thumb = img.resize(avail_w, avail_h, FilterType::Triangle).to_rgba8();
        let (tw, th) = thumb.dimensions();
        let ox = pr.x0 + (pr.x1.saturating_sub(pr.x0 + tw as usize)) / 2;
        let oy = pr.y0 + (pr.y1.saturating_sub(pr.y0 + th as usize)) / 2;

        fill_rect(
            &mut buffer,
            w,
            h,
            &Rect {
                x0: ox.saturating_sub(3),
                y0: oy.saturating_sub(3),
                x1: ox + tw as usize + 3,
                y1: oy + th as usize + 3,
            },
            0x003B7EA5,
        );

        for y in 0..th {
            for x in 0..tw {
                let p = thumb.get_pixel(x, y);
                let dx = ox + x as usize;
                let dy = oy + y as usize;
                if dx < w && dy < h {
                    let rgb = ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | (p[2] as u32);
                    buffer[dy * w + dx] = rgb;
                }
            }
        }
    }

    let polpo_color = if setup.polpo { 0x001E5F4B } else { 0x004A242B };
    fill_rect(&mut buffer, w, h, &layout.polpo_rect, polpo_color);
    let polpo_txt = if setup.polpo {
        if is_it { "POLPO: SI" } else { "OCTOPUS: YES" }
    } else if is_it {
        "POLPO: NO"
    } else {
        "OCTOPUS: NO"
    };
    draw_text_clipped(
        &mut buffer,
        w,
        h,
        layout.polpo_rect.x0 + 12,
        layout.polpo_rect.y0 + 7,
        2,
        layout.polpo_rect.x1.saturating_sub(8),
        polpo_txt,
        0x00FFFFFF,
    );

    let total_fish = setup.total_fish();
    let tot_txt = if is_it {
        format!("PESCI: {total_fish}/{MAX_TOTAL_FISH}")
    } else {
        format!("FISH: {total_fish}/{MAX_TOTAL_FISH}")
    };
    draw_text(
        &mut buffer,
        w,
        h,
        layout.polpo_rect.x1 + 16,
        layout.polpo_rect.y0 + 7,
        2,
        &tot_txt,
        0x00A9D6E5,
    );

    for i in 0..6 {
        let fr = &layout.fish_rects[i];
        fill_rect(&mut buffer, w, h, &fr.box_rect, 0x00152C44);

        let label = format!("P{}", i + 1);
        draw_text(
            &mut buffer,
            w,
            h,
            fr.box_rect.x0 + 8,
            fr.box_rect.y0 + 7,
            2,
            &label,
            0x00F0F8FF,
        );

        let count_str = format!("{}", setup.fish_counts[i]);
        draw_text(
            &mut buffer,
            w,
            h,
            fr.box_rect.x0 + 40,
            fr.box_rect.y0 + 7,
            2,
            &count_str,
            0x004CC9F0,
        );

        let can_dec = setup.fish_counts[i] > 0;
        fill_rect(
            &mut buffer,
            w,
            h,
            &fr.minus,
            if can_dec { 0x0026466D } else { 0x00172536 },
        );
        draw_text(
            &mut buffer,
            w,
            h,
            fr.minus.x0 + 7,
            fr.minus.y0 + 7,
            2,
            "-",
            if can_dec { 0x00FFFFFF } else { 0x006C8299 },
        );

        let can_inc = setup.fish_counts[i] < MAX_PER_FISH && total_fish < MAX_TOTAL_FISH;
        fill_rect(
            &mut buffer,
            w,
            h,
            &fr.plus,
            if can_inc { 0x002B7A78 } else { 0x00172536 },
        );
        draw_text(
            &mut buffer,
            w,
            h,
            fr.plus.x0 + 7,
            fr.plus.y0 + 7,
            2,
            "+",
            if can_inc { 0x00FFFFFF } else { 0x006C8299 },
        );
    }

    let bub_color = if setup.bubble_level == 0 {
        0x004A242B
    } else {
        0x00173A5E
    };
    fill_rect(&mut buffer, w, h, &layout.bubbles_rect, bub_color);
    draw_text_clipped(
        &mut buffer,
        w,
        h,
        layout.bubbles_rect.x0 + 10,
        layout.bubbles_rect.y0 + 7,
        2,
        layout.bubbles_rect.x1.saturating_sub(8),
        &setup.bubble_label(is_it),
        0x00E0F7FF,
    );

    let spd_color = if setup.bubble_level == 0 {
        0x00172536
    } else {
        0x0018435A
    };
    fill_rect(&mut buffer, w, h, &layout.bubble_speed_rect, spd_color);
    draw_text_clipped(
        &mut buffer,
        w,
        h,
        layout.bubble_speed_rect.x0 + 10,
        layout.bubble_speed_rect.y0 + 7,
        2,
        layout.bubble_speed_rect.x1.saturating_sub(8),
        &setup.bubble_speed_label(is_it),
        if setup.bubble_level == 0 {
            0x006C8299
        } else {
            0x00A9D6E5
        },
    );

    fill_rect(
        &mut buffer,
        w,
        h,
        &layout.screensaver_rect,
        if setup.screensaver_enabled {
            0x001E5F4B
        } else {
            0x004A242B
        },
    );
    draw_text_clipped(
        &mut buffer,
        w,
        h,
        layout.screensaver_rect.x0 + 8,
        layout.screensaver_rect.y0 + 7,
        2,
        layout.screensaver_rect.x1.saturating_sub(6),
        &setup.screensaver_label(is_it),
        0x00FFFFFF,
    );

    fill_rect(
        &mut buffer,
        w,
        h,
        &layout.saver_minutes_rect,
        if setup.screensaver_enabled && setup.screensaver_minutes > 0 {
            0x00173A5E
        } else {
            0x00172536
        },
    );
    draw_text_clipped(
        &mut buffer,
        w,
        h,
        layout.saver_minutes_rect.x0 + 8,
        layout.saver_minutes_rect.y0 + 7,
        2,
        layout.saver_minutes_rect.x1.saturating_sub(6),
        &setup.screensaver_minutes_label(is_it),
        0x00E0F7FF,
    );

    fill_rect(
        &mut buffer,
        w,
        h,
        &layout.disable_others_rect,
        if setup.disable_other_savers {
            0x0018435A
        } else {
            0x00263238
        },
    );
    draw_text_clipped(
        &mut buffer,
        w,
        h,
        layout.disable_others_rect.x0 + 8,
        layout.disable_others_rect.y0 + 7,
        2,
        layout.disable_others_rect.x1.saturating_sub(6),
        &setup.disable_others_label(is_it),
        0x00A9D6E5,
    );

    fill_rect(&mut buffer, w, h, &layout.lang_rect, 0x001E3A5F);
    draw_text(
        &mut buffer,
        w,
        h,
        layout.lang_rect.x0 + 16,
        layout.lang_rect.y0 + 11,
        2,
        if is_it { "IT/EN" } else { "EN/IT" },
        0x00A9D6E5,
    );

    fill_rect(&mut buffer, w, h, &layout.about_rect, 0x00274C77);
    draw_text_clipped(
        &mut buffer,
        w,
        h,
        layout.about_rect.x0 + 16,
        layout.about_rect.y0 + 11,
        2,
        layout.about_rect.x1.saturating_sub(8),
        "ABOUT",
        0x00E0F7FF,
    );

    fill_rect(&mut buffer, w, h, &layout.test_saver_rect, 0x00185A7D);
    let test_label = if is_it { "PROVA SAVER" } else { "TEST SAVER" };
    draw_text_clipped(
        &mut buffer,
        w,
        h,
        layout.test_saver_rect.x0 + 14,
        layout.test_saver_rect.y0 + 11,
        2,
        layout.test_saver_rect.x1.saturating_sub(8),
        test_label,
        0x00E0F7FF,
    );

    fill_rect(&mut buffer, w, h, &layout.apply_rect, 0x002B9348);
    let apply_label = if is_it { "APPLICA" } else { "APPLY" };
    draw_text(
        &mut buffer,
        w,
        h,
        layout.apply_rect.x0 + 24,
        layout.apply_rect.y0 + 11,
        2,
        apply_label,
        0x00FFFFFF,
    );

    let _ = buffer.present();
}

fn window_title(selected: usize, setup: &AquariumSetup, is_it: bool) -> String {
    let item = &BACKGROUNDS[selected];
    let nome = if is_it { item.name_it } else { item.name_en };
    let total = setup.total_fish();
    if is_it {
        format!(
            "Marine Aquarium Screensaver — {} | Pesci: {}/{} | Polpo: {} | Bollicine: {} | Saver: {}",
            nome,
            total,
            MAX_TOTAL_FISH,
            if setup.polpo { "SI" } else { "NO" },
            setup.bubble_config_value().to_ascii_uppercase(),
            if setup.screensaver_enabled && setup.screensaver_minutes > 0 {
                format!("{}M", setup.screensaver_minutes)
            } else {
                "NO".to_string()
            }
        )
    } else {
        format!(
            "Marine Aquarium Screensaver — {} | Fish: {}/{} | Octopus: {} | Bubbles: {} | Saver: {}",
            nome,
            total,
            MAX_TOTAL_FISH,
            if setup.polpo { "YES" } else { "NO" },
            setup.bubble_config_value().to_ascii_uppercase(),
            if setup.screensaver_enabled && setup.screensaver_minutes > 0 {
                format!("{}M", setup.screensaver_minutes)
            } else {
                "OFF".to_string()
            }
        )
    }
}

struct AboutWindowState {
    window: Arc<Window>,
    surface: Surface<Arc<Window>, Arc<Window>>,
    cursor: (f64, f64),
}

fn main() {
    let Some(_instance_lock) = acquire_gui_instance_lock() else {
        return;
    };

    let mut is_it = detect_italian();
    let mut selected = initial_index();
    let mut setup = load_aquarium_setup();
    let mut cursor = (0.0f64, 0.0f64);
    let mut about_win: Option<AboutWindowState> = None;
    let app_icon = load_embedded_icon();

    let event_loop = EventLoop::new().expect("event loop");
    event_loop.set_control_flow(ControlFlow::Wait);

    let mut main_builder = WindowBuilder::new()
        .with_title(window_title(selected, &setup, is_it))
        .with_inner_size(winit::dpi::LogicalSize::new(1080.0, 620.0));
    if let Some(ref ic) = app_icon {
        main_builder = main_builder.with_window_icon(Some(ic.clone()));
    }

    let window = Arc::new(main_builder.build(&event_loop).expect("window"));

    let context = Context::new(window.clone()).expect("softbuffer context");
    let mut surface = Surface::new(&context, window.clone()).expect("softbuffer surface");

    let _ = event_loop.run(move |event, elwt| match event {
        Event::WindowEvent {
            window_id, event, ..
        } => {
            if let Some(about) = about_win.as_mut() {
                if about.window.id() == window_id {
                    match event {
                        WindowEvent::CloseRequested => {
                            about_win = None;
                        }
                        WindowEvent::Resized(_) => {
                            about.window.request_redraw();
                        }
                        WindowEvent::CursorMoved { position, .. } => {
                            about.cursor = (position.x, position.y);
                        }
                        WindowEvent::MouseInput {
                            state: ElementState::Pressed,
                            button: MouseButton::Left,
                            ..
                        } => {
                            let s = about.window.inner_size();
                            let layout = compute_about_layout(s.width, s.height);
                            if layout.donate_rect.contains(about.cursor.0, about.cursor.1) {
                                open_donation_link();
                            } else if layout.close_rect.contains(about.cursor.0, about.cursor.1) {
                                about_win = None;
                            }
                        }
                        WindowEvent::KeyboardInput {
                            event:
                                KeyEvent {
                                    state: ElementState::Pressed,
                                    logical_key: Key::Named(NamedKey::Escape),
                                    ..
                                },
                            ..
                        } => {
                            about_win = None;
                        }
                        WindowEvent::RedrawRequested => {
                            let s = about.window.inner_size();
                            draw_about_window(&mut about.surface, s.width, s.height, is_it);
                        }
                        _ => {}
                    }
                    return;
                }
            }

            if window_id != window.id() {
                return;
            }

            match event {
                WindowEvent::CloseRequested => elwt.exit(),
                WindowEvent::Resized(_) => window.request_redraw(),
                WindowEvent::CursorMoved { position, .. } => {
                    cursor = (position.x, position.y);
                }
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                    ..
                } => {
                    let s = window.inner_size();
                    let layout = compute_layout(s.width, s.height);

                    if layout.apply_rect.contains(cursor.0, cursor.1) {
                        save_background(BACKGROUNDS[selected].id);
                        save_aquarium_setup(&setup);
                        elwt.exit();
                        return;
                    }

                    if layout.test_saver_rect.contains(cursor.0, cursor.1) {
                        launch_screensaver_test(BACKGROUNDS[selected].id, &setup);
                        return;
                    }

                    if layout.about_rect.contains(cursor.0, cursor.1) {
                        if let Some(existing) = about_win.as_ref() {
                            existing.window.focus_window();
                            existing.window.request_redraw();
                        } else {
                            let mut ab = WindowBuilder::new()
                                .with_title("About — Marine Aquarium")
                                .with_inner_size(winit::dpi::LogicalSize::new(640.0, 260.0))
                                .with_resizable(false);
                            if let Some(ref ic) = app_icon {
                                ab = ab.with_window_icon(Some(ic.clone()));
                            }
                            if let Ok(aw) = ab.build(elwt) {
                                let aw_arc = Arc::new(aw);
                                if let Ok(asurf) = Surface::new(&context, aw_arc.clone()) {
                                    aw_arc.request_redraw();
                                    about_win = Some(AboutWindowState {
                                        window: aw_arc,
                                        surface: asurf,
                                        cursor: (0.0, 0.0),
                                    });
                                }
                            }
                        }
                        return;
                    }

                    if layout.lang_rect.contains(cursor.0, cursor.1) {
                        is_it = !is_it;
                        window.set_title(&window_title(selected, &setup, is_it));
                        if let Some(about) = about_win.as_ref() {
                            about.window.request_redraw();
                        }
                        window.request_redraw();
                        return;
                    }

                    if layout.polpo_rect.contains(cursor.0, cursor.1) {
                        setup.polpo = !setup.polpo;
                        window.set_title(&window_title(selected, &setup, is_it));
                        window.request_redraw();
                        return;
                    }

                    if layout.bubbles_rect.contains(cursor.0, cursor.1) {
                        setup.cycle_bubbles();
                        window.set_title(&window_title(selected, &setup, is_it));
                        window.request_redraw();
                        return;
                    }

                    if layout.bubble_speed_rect.contains(cursor.0, cursor.1) {
                        setup.cycle_bubble_speed();
                        window.set_title(&window_title(selected, &setup, is_it));
                        window.request_redraw();
                        return;
                    }

                    if layout.screensaver_rect.contains(cursor.0, cursor.1) {
                        setup.cycle_screensaver();
                        window.set_title(&window_title(selected, &setup, is_it));
                        window.request_redraw();
                        return;
                    }

                    if layout.saver_minutes_rect.contains(cursor.0, cursor.1) {
                        setup.cycle_screensaver_minutes();
                        window.set_title(&window_title(selected, &setup, is_it));
                        window.request_redraw();
                        return;
                    }

                    if layout.disable_others_rect.contains(cursor.0, cursor.1) {
                        setup.cycle_disable_other_savers();
                        window.set_title(&window_title(selected, &setup, is_it));
                        window.request_redraw();
                        return;
                    }

                    for (i, fr) in layout.fish_rects.iter().enumerate() {
                        if fr.minus.contains(cursor.0, cursor.1) {
                            setup.fish_counts[i] = setup.fish_counts[i].saturating_sub(1);
                            window.set_title(&window_title(selected, &setup, is_it));
                            window.request_redraw();
                            return;
                        }
                        if fr.plus.contains(cursor.0, cursor.1) {
                            setup.try_increment_fish(i);
                            window.set_title(&window_title(selected, &setup, is_it));
                            window.request_redraw();
                            return;
                        }
                    }

                    for (i, r) in layout.row_rects.iter().enumerate() {
                        if r.contains(cursor.0, cursor.1) {
                            selected = i;
                            window.set_title(&window_title(selected, &setup, is_it));
                            window.request_redraw();
                            break;
                        }
                    }
                }
                WindowEvent::KeyboardInput {
                    event:
                        KeyEvent {
                            state: ElementState::Pressed,
                            logical_key,
                            ..
                        },
                    ..
                } => match logical_key {
                    Key::Named(NamedKey::Escape) => elwt.exit(),
                    Key::Named(NamedKey::ArrowDown) => {
                        selected = (selected + 1) % BACKGROUNDS.len();
                        window.set_title(&window_title(selected, &setup, is_it));
                        window.request_redraw();
                    }
                    Key::Named(NamedKey::ArrowUp) => {
                        selected = (selected + BACKGROUNDS.len() - 1) % BACKGROUNDS.len();
                        window.set_title(&window_title(selected, &setup, is_it));
                        window.request_redraw();
                    }
                    Key::Character(ref c) => {
                        if let Ok(n) = c.trim().parse::<usize>() {
                            if (1..=BACKGROUNDS.len()).contains(&n) {
                                selected = n - 1;
                                window.set_title(&window_title(selected, &setup, is_it));
                                window.request_redraw();
                            }
                        }
                    }
                    Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Space) => {
                        save_background(BACKGROUNDS[selected].id);
                        save_aquarium_setup(&setup);
                        elwt.exit();
                    }
                    _ => {}
                },
                WindowEvent::RedrawRequested => {
                    let s = window.inner_size();
                    draw_window(&mut surface, s.width, s.height, selected, &setup, is_it);
                }
                _ => {}
            }
        }
        _ => {}
    });
}
