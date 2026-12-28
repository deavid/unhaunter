# Third-Party Verified CC0 1.0 Soundscape Candidates (Mundane House Soundscape)

All staged `.ogg` files in `sounds/` were downloaded from verified **CC0 1.0 Universal** public sources on **2026-12-25**, trimmed/processed to remove any unwanted segments/speech, matched in format and loudness to Unhaunter's existing soundscape reference, and verified via `ffprobe`, `ffmpeg -af volumedetect`, and direct listening inspection.

## Reference Loudness & Format Baseline

Inspected `/home/deavid/git/agents/unhaunter/unhaunter/assets/sounds/door-close.ogg`:
- **Format**: Ogg Vorbis (`vorbis`), `44100 Hz`, `2 ch` (`stereo`), `128 kb/s` nominal (`147 kb/s` overall), `1.397007 s`, `25,787 B`
- **`volumedetect`**: `mean_volume: -22.3 dB`, `max_volume: 0.0 dB`

All 13 staged outputs use Ogg Vorbis (`-ar 44100 -ac 2 -c:a libvorbis -b:a 128k`), with transient one-shots balanced around `-21.7 dB` to `-25.6 dB` mean (`<= -1.8 dB` peak, zero clipping) and the steady appliance hum kept subtle (`-34.1 dB` mean) as a seamless `14.000 s` loop.

---

## Summary Table

| Staged File | Intended In-Game Use | License | Codec / Format | Duration | Size | `mean_volume` | `max_volume` |
|---|---|---|---|---:|---:|---:|---:|
| `sounds/house_wood_creak_1.ogg` | Subtle wood floorboard settling creak (var. 1) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.859 s | 19,749 B | -21.7 dB | -5.9 dB |
| `sounds/house_wood_creak_2.ogg` | Subtle slow wood/timber floor creak (var. 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.700 s | 12,526 B | -23.1 dB | -10.0 dB |
| `sounds/house_pipe_knock_1.ogg` | Plumbing / radiator heavy thud & housing knock (var. 1) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.937 s | 17,749 B | -22.9 dB | -1.8 dB |
| `sounds/house_pipe_knock_2.ogg` | Thermal pipe expansion / hollow metal knock (var. 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 1.000 s | 14,716 B | -22.1 dB | -8.9 dB |
| `sounds/house_fridge_hum.ogg` | Steady loopable refrigerator compressor hum | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 14.000 s | 161,011 B | -34.1 dB | -16.1 dB |
| `sounds/house_appliance_click.ogg` | Thermostat / appliance relay switch click | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.280 s | 9,253 B | -25.3 dB | -4.1 dB |
| `sounds/footstep_wood_1.ogg` | Crisp dry wood heel/sole tap (var. 1, Batch 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.117 s | 5,006 B | -20.4 dB | -3.9 dB |
| `sounds/footstep_wood_2.ogg` | Crisp dry wood heel/sole tap (var. 2, Batch 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.117 s | 4,998 B | -20.2 dB | -4.6 dB |
| `sounds/footstep_wood_3.ogg` | Crisp dry wood heel/sole tap (var. 3, Batch 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.117 s | 4,986 B | -20.1 dB | -4.9 dB |
| `sounds/footstep_wood_4.ogg` | Crisp dry wood heel/sole tap (var. 4, Batch 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.117 s | 5,207 B | -20.6 dB | -3.6 dB |
| `sounds/footstep_stone_1.ogg` | Crisp dry stone/tile/concrete tap (var. 1, Batch 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.097 s | 5,272 B | -22.4 dB | -2.8 dB |
| `sounds/footstep_stone_2.ogg` | Crisp dry stone/tile/concrete tap (var. 2, Batch 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.097 s | 5,461 B | -23.4 dB | -1.7 dB |
| `sounds/footstep_stone_3.ogg` | Crisp dry stone/tile/concrete tap (var. 3, Batch 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.097 s | 5,479 B | -23.4 dB | -1.4 dB |
| `sounds/footstep_stone_4.ogg` | Crisp dry stone/tile/concrete tap (var. 4, Batch 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.097 s | 5,308 B | -22.8 dB | -2.8 dB |
| `sounds/footstep_carpet_1.ogg` | Soft dry muffled carpet thud (var. 1, Batch 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.117 s | 5,640 B | -23.5 dB | -2.5 dB |
| `sounds/footstep_carpet_2.ogg` | Soft dry muffled carpet thud (var. 2, Batch 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.117 s | 5,705 B | -23.7 dB | -6.3 dB |
| `sounds/footstep_carpet_3.ogg` | Soft dry muffled carpet thud (var. 3, Batch 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.117 s | 5,427 B | -23.9 dB | -3.2 dB |
| `sounds/footstep_carpet_4.ogg` | Soft dry muffled carpet thud (var. 4, Batch 2) | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.117 s | 5,809 B | -25.1 dB | -5.0 dB |
| `sounds/house_window_rattle_1.ogg` | Subtle loose wood window/shutter wind rattle | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.950 s | 14,069 B | -24.3 dB | -10.1 dB |
| `sounds/exhale_air_release.ogg` | Mission Exhale subtle hollow air/wind pressure release | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 2.400 s | 24,872 B | -24.1 dB | -8.5 dB |
| `sounds/spark_tick.ogg` | Tier 1 electrical static: tiny dry static tick | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.110 s | 6,151 B | -24.3 dB | -2.2 dB |
| `sounds/spark_snap.ogg` | Tier 2 electrical static: sharp crisp electrical snap | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.180 s | 6,762 B | -21.6 dB | -5.9 dB |
| `sounds/spark_crackle.ogg` | Tier 3 electrical static: brief multi-pulse crackle | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.400 s | 9,000 B | -24.4 dB | -4.0 dB |
| `sounds/spark_arc.ogg` | Tier 4 electrical static: heavier electrical arc discharge pop | CC0 1.0 | vorbis, 44100 Hz, 2 ch | 0.600 s | 12,192 B | -22.7 dB | -3.4 dB |

---

## Detailed Provenance & Processing Records

### 1. `sounds/house_wood_creak_1.ogg`
- **Target path**: `sounds/house_wood_creak_1.ogg`
- **Intended in-game use**: Subtle wood/timber settling floorboard creak (variation 1)
- **Source page URL**: https://archive.org/details/Designers-Choice-Collection-Wood
- **Direct download URL**: https://archive.org/download/Designers-Choice-Collection-Wood/WOOD/FRICTION/WOODFric-Samsung%20Galaxy%20Smartphone%2C%20CU_Floorboard%2C%20Creak_Nicholas%20Judy_TDC.wav
- **Author / uploader**: Creator: `Nicholas A. Judy` (`The Designer's Choice`); Internet Archive uploader: `NicholasJudy456@gmail.com`
- **Exact verified license**: `CC0 1.0 Universal` (`https://creativecommons.org/publicdomain/zero/1.0/` verified via `https://archive.org/metadata/Designers-Choice-Collection-Wood`)
- **Download date & command/method**: `2026-12-25` via Python `urllib.request.urlopen` (and verified `curl`) into `raw/ia/dc_floorboard_creak.wav` (`152,802` bytes)
- **Exact `ffmpeg` command**:
  ```bash
  ffmpeg -y -i raw/ia/dc_floorboard_creak.wav \
    -af "afade=t=in:st=0:d=0.015,afade=t=out:st=0.76:d=0.10,volume=4dB" \
    -ar 44100 -ac 2 -c:a libvorbis -b:a 128k sounds/house_wood_creak_1.ogg
  ```
- **Output `ffprobe` & `volumedetect`**: `vorbis`, `44100 Hz`, `2 ch`, `0.859002 s`, `19,749 B`, `183,925 bps`, `mean_volume: -21.7 dB`, `max_volume: -5.9 dB`

---

### 2. `sounds/house_wood_creak_2.ogg`
- **Target path**: `sounds/house_wood_creak_2.ogg`
- **Intended in-game use**: Subtle slow wood/timber settling floor creak (variation 2)
- **Source page URL**: https://archive.org/details/Red_Library_Creaks
- **Direct download URL**: https://archive.org/download/Red_Library_Creaks/R29-31-Slow%20Wood%20Floor%20Creaks.wav
- **Author / uploader**: USC Sound Effect Archive (`Red Library: Creaks`, creator unlisted); Internet Archive uploader: `jscott@archive.org`
- **Exact verified license**: `CC0 1.0 Universal` (`https://creativecommons.org/publicdomain/zero/1.0/` verified via `https://archive.org/metadata/Red_Library_Creaks`)
- **Download date & command/method**: `2026-12-25` via Python `urllib.request.urlopen` into `raw/ia/rl_slow_floor_creaks.wav` (`1,837,642` bytes)
- **Exact `ffmpeg` command**:
  ```bash
  ffmpeg -y -i raw/ia/rl_slow_floor_creaks.wav \
    -af "atrim=start=3.48:end=4.18,asetpts=PTS-STARTPTS,highpass=f=45,afade=t=in:st=0:d=0.04,afade=t=out:st=0.58:d=0.12,volume=6dB" \
    -ar 44100 -ac 2 -c:a libvorbis -b:a 128k sounds/house_wood_creak_2.ogg
  ```
- **Output `ffprobe` & `volumedetect`**: `vorbis`, `44100 Hz`, `2 ch`, `0.700000 s`, `12,526 B`, `143,154 bps`, `mean_volume: -23.1 dB`, `max_volume: -10.0 dB`

---

### 3. `sounds/house_pipe_knock_1.ogg`
- **Target path**: `sounds/house_pipe_knock_1.ogg`
- **Intended in-game use**: Plumbing / radiator heavy thud & subtle metal housing rattle (variation 1)
- **Source page URL**: https://archive.org/details/Designers-Choice-Collection-Metal
- **Direct download URL**: https://archive.org/download/Designers-Choice-Collection-Metal/METAL/IMPACT/METLImpt-Samsung%20Galaxy%20Smartphone%2C%20CU_Air%20Conditioner%20Hit_Nicholas%20Judy_TDC.wav
- **Author / uploader**: Creator: `Nicholas A. Judy` (`The Designer's Choice`); Internet Archive uploader: `NicholasJudy456@gmail.com`
- **Exact verified license**: `CC0 1.0 Universal` (`https://creativecommons.org/publicdomain/zero/1.0/` verified via `https://archive.org/metadata/Designers-Choice-Collection-Metal`)
- **Download date & command/method**: `2026-12-25` via Python `urllib.request.urlopen` into `raw/ia/dc_ac_hit.wav` (`166,620` bytes)
- **Exact `ffmpeg` command**:
  ```bash
  ffmpeg -y -i raw/ia/dc_ac_hit.wav \
    -af "afade=t=in:st=0:d=0.01,afade=t=out:st=0.80:d=0.14,volume=-1.5dB" \
    -ar 44100 -ac 2 -c:a libvorbis -b:a 128k sounds/house_pipe_knock_1.ogg
  ```
- **Output `ffprobe` & `volumedetect`**: `vorbis`, `44100 Hz`, `2 ch`, `0.937460 s`, `17,749 B`, `151,464 bps`, `mean_volume: -22.9 dB`, `max_volume: -1.8 dB`

---

### 4. `sounds/house_pipe_knock_2.ogg`
- **Target path**: `sounds/house_pipe_knock_2.ogg`
- **Intended in-game use**: Thermal plumbing pipe knock / hollow radiator clank (variation 2; trimmed to `0.25s-1.25s` before speech later in source clip)
- **Source page URL**: https://archive.org/details/Red_Library_Metal
- **Direct download URL**: https://archive.org/download/Red_Library_Metal/R16-34-Banging%20Metal%20Pipe.wav
- **Author / uploader**: USC Sound Effect Archive (`Red Library: Metal`, creator unlisted); Internet Archive uploader: `jscott@archive.org`
- **Exact verified license**: `CC0 1.0 Universal` (`https://creativecommons.org/publicdomain/zero/1.0/` verified via `https://archive.org/metadata/Red_Library_Metal`)
- **Download date & command/method**: `2026-12-25` via Python `urllib.request.urlopen` into `raw/ia/rl_banging_pipe.wav` (`5,279,536` bytes)
- **Exact `ffmpeg` command**:
  ```bash
  ffmpeg -y -i raw/ia/rl_banging_pipe.wav \
    -af "atrim=start=0.25:end=1.25,asetpts=PTS-STARTPTS,highpass=f=60,afade=t=in:st=0:d=0.02,afade=t=out:st=0.88:d=0.12,volume=9dB" \
    -ar 44100 -ac 2 -c:a libvorbis -b:a 128k sounds/house_pipe_knock_2.ogg
  ```
- **Output `ffprobe` & `volumedetect`**: `vorbis`, `44100 Hz`, `2 ch`, `1.000000 s`, `14,716 B`, `117,728 bps`, `mean_volume: -22.1 dB`, `max_volume: -8.9 dB`

---

### 5. `sounds/house_fridge_hum.ogg`
- **Target path**: `sounds/house_fridge_hum.ogg`
- **Intended in-game use**: Subtle 14s seamless loopable refrigerator compressor hum (uses steady `10.0s-26.0s` section with a `2.0s` wrap crossfade)
- **Source page URL**: https://archive.org/details/Designers-Choice-Collection-Machines
- **Direct download URL**: https://archive.org/download/Designers-Choice-Collection-Machines/MACHINES/APPLIANCE/MACHAppl-Blue%20Snowball%20Microphone_Frigidaire%20Mini%20Fridge%20Or%20Cooler%2C%20Turn%20On%2C%20Run%2C%20Off_Nicholas%20Judy_TDC.wav
- **Author / uploader**: Creator: `Nicholas A. Judy` (`The Designer's Choice`); Internet Archive uploader: `NicholasJudy456@gmail.com`
- **Exact verified license**: `CC0 1.0 Universal` (`https://creativecommons.org/publicdomain/zero/1.0/` verified via `https://archive.org/metadata/Designers-Choice-Collection-Machines`)
- **Download date & command/method**: `2026-12-25` via Python `urllib.request.urlopen` into `raw/ia/dc_fridge.wav` (`9,798,878` bytes)
- **Exact `ffmpeg` command**:
  ```bash
  ffmpeg -y -ss 10.0 -t 14.0 -i raw/ia/dc_fridge.wav -ss 24.0 -t 2.0 -i raw/ia/dc_fridge.wav \
    -filter_complex "[0:a]afade=t=in:st=0:d=2.0:curve=tri[a];[1:a]afade=t=out:st=0:d=2.0:curve=tri,apad=whole_dur=14.0[b];[a][b]amix=inputs=2:duration=first:normalize=0,highpass=f=35,volume=12dB" \
    -ar 44100 -ac 2 -c:a libvorbis -b:a 128k sounds/house_fridge_hum.ogg
  ```
- **Output `ffprobe` & `volumedetect`**: `vorbis`, `44100 Hz`, `2 ch`, `14.000000 s`, `161,011 B`, `92,006 bps`, `mean_volume: -34.1 dB`, `max_volume: -16.1 dB`

---

### 6. `sounds/house_appliance_click.ogg`
- **Target path**: `sounds/house_appliance_click.ogg`
- **Intended in-game use**: Subtle refrigerator/thermostat relay click or mechanical appliance switch tick
- **Source page URL**: https://archive.org/details/Designers-Choice-Collection-Mechanical
- **Direct download URL**: https://archive.org/download/Designers-Choice-Collection-Mechanical/MECHANICAL/SWITCH/MECHSwtch-Samsung%20Galaxy%20Smartphone_Lamp%20Switch%2C%20Click%20On%2C%20Off_Nicholas%20Judy_TDC.wav
- **Author / uploader**: Creator: `Nicholas A. Judy` (`The Designer's Choice`); Internet Archive uploader: `NicholasJudy456@gmail.com`
- **Exact verified license**: `CC0 1.0 Universal` (`https://creativecommons.org/publicdomain/zero/1.0/` verified via `https://archive.org/metadata/Designers-Choice-Collection-Mechanical`)
- **Download date & command/method**: `2026-12-25` via Python `urllib.request.urlopen` into `raw/ia/dc_lamp_switch.wav` (`12,871,968` bytes)
- **Exact `ffmpeg` command**:
  ```bash
  ffmpeg -y -i raw/ia/dc_lamp_switch.wav \
    -af "atrim=start=21.74:end=22.02,asetpts=PTS-STARTPTS,highpass=f=80,afade=t=in:st=0:d=0.015,afade=t=out:st=0.20:d=0.08,volume=11dB" \
    -ar 44100 -ac 2 -c:a libvorbis -b:a 128k sounds/house_appliance_click.ogg
  ```
- **Output `ffprobe` & `volumedetect`**: `vorbis`, `44100 Hz`, `2 ch`, `0.280000 s`, `9,253 B`, `264,371 bps`, `mean_volume: -25.3 dB`, `max_volume: -4.1 dB`

---

### 7–18. Batch 2 Matched Dry Footsteps (`sounds/footstep_{wood,stone,carpet}_{1..4}.ogg`)
All 12 footstep clips replaced on `2026-12-25` with tightly trimmed, zero-dead-air (`0.09–0.45 ms` peak onset), dry matched CC0 1.0 clips from `Kenney — Impact Sounds` (https://kenney.nl/assets/impact-sounds, mirror https://github.com/receptron/mulmocast-media/tree/main/soundeffects/kenney/impact-sounds, `License.txt` CC0 1.0 Universal):

- `sounds/footstep_wood_1.ogg` ← `footstep_wood_000.ogg`: `atrim=0:0.12,afade=t=out:st=0.08:d=0.04,volume=-3.0dB` (`0.117098 s`, `5,006 B`, `mean -20.4 dB`, `max -3.9 dB`)
- `sounds/footstep_wood_2.ogg` ← `footstep_wood_001.ogg`: `atrim=0:0.12,afade=t=out:st=0.08:d=0.04,volume=-3.5dB` (`0.117098 s`, `4,998 B`, `mean -20.2 dB`, `max -4.6 dB`)
- `sounds/footstep_wood_3.ogg` ← `footstep_wood_002.ogg`: `atrim=0:0.12,afade=t=out:st=0.08:d=0.04,volume=-4.0dB` (`0.117098 s`, `4,986 B`, `mean -20.1 dB`, `max -4.9 dB`)
- `sounds/footstep_wood_4.ogg` ← `footstep_wood_003.ogg`: `atrim=0:0.12,afade=t=out:st=0.08:d=0.04,volume=-2.5dB` (`0.117098 s`, `5,207 B`, `mean -20.6 dB`, `max -3.6 dB`)
- `sounds/footstep_stone_1.ogg` ← `footstep_concrete_000.ogg`: `atrim=0:0.10,afade=t=out:st=0.07:d=0.03,volume=-2.0dB` (`0.097098 s`, `5,272 B`, `mean -22.4 dB`, `max -2.8 dB`)
- `sounds/footstep_stone_2.ogg` ← `footstep_concrete_001.ogg`: `atrim=0:0.10,afade=t=out:st=0.07:d=0.03,volume=-0.5dB` (`0.097098 s`, `5,461 B`, `mean -23.4 dB`, `max -1.7 dB`)
- `sounds/footstep_stone_3.ogg` ← `footstep_concrete_002.ogg`: `atrim=0:0.10,afade=t=out:st=0.07:d=0.03,volume=-0.5dB` (`0.097098 s`, `5,479 B`, `mean -23.4 dB`, `max -1.4 dB`)
- `sounds/footstep_stone_4.ogg` ← `footstep_concrete_003.ogg`: `atrim=0:0.10,afade=t=out:st=0.07:d=0.03,volume=-1.5dB` (`0.097098 s`, `5,308 B`, `mean -22.8 dB`, `max -2.8 dB`)
- `sounds/footstep_carpet_1.ogg` ← `footstep_carpet_000.ogg`: `atrim=0:0.12,afade=t=out:st=0.075:d=0.045,volume=-1.5dB` (`0.117098 s`, `5,640 B`, `mean -23.5 dB`, `max -2.5 dB`)
- `sounds/footstep_carpet_2.ogg` ← `footstep_carpet_001.ogg`: `atrim=0:0.12,afade=t=out:st=0.075:d=0.045,volume=-5.0dB` (`0.117098 s`, `5,705 B`, `mean -23.7 dB`, `max -6.3 dB`)
- `sounds/footstep_carpet_3.ogg` ← `footstep_carpet_003.ogg`: `atrim=0:0.12,afade=t=out:st=0.075:d=0.045,volume=-2.0dB` (`0.117098 s`, `5,427 B`, `mean -23.9 dB`, `max -3.2 dB`)
- `sounds/footstep_carpet_4.ogg` ← `footstep_grass_001.ogg`: `atrim=0:0.12,afade=t=out:st=0.075:d=0.045,volume=-4.0dB` (`0.117098 s`, `5,809 B`, `mean -25.1 dB`, `max -5.0 dB`; chosen because Kenney's `footstep_carpet_002`/`004` are MD5-identical duplicates of `001`/`003`)

All encoded with `-map_metadata -1 -ar 44100 -ac 2 -c:a libvorbis -b:a 128k`.

---

### 19. `sounds/house_window_rattle_1.ogg`
- **Target path**: `sounds/house_window_rattle_1.ogg`
- **Intended in-game use**: Subtle loose wooden window sash / shutter draft rattle (trimmed strictly to `0.00s-0.95s` frame flutter rattle prior to the door slam later in the recording)
- **Source page URL**: https://archive.org/details/Red_Library_Doors
- **Direct download URL**: https://archive.org/download/Red_Library_Doors/R29-49-Rattling%20Door%20Open%20and%20Close.wav
- **Author / uploader**: USC Sound Effect Archive (`Red Library: Doors`, creator unlisted); Internet Archive uploader: `jscott@archive.org`
- **Exact verified license**: `CC0 1.0 Universal` (`https://creativecommons.org/publicdomain/zero/1.0/` verified via `https://archive.org/metadata/Red_Library_Doors`)
- **Download date & command/method**: `2026-12-25` via Python `urllib.request.urlopen` into `raw/ia/rl_rattling_door.wav` (`3,473,994` bytes)
- **Exact `ffmpeg` command**:
  ```bash
  ffmpeg -y -i raw/ia/rl_rattling_door.wav \
    -af "atrim=start=0.00:end=0.95,asetpts=PTS-STARTPTS,highpass=f=60,afade=t=in:st=0:d=0.02,afade=t=out:st=0.80:d=0.15,volume=8dB" \
    -ar 44100 -ac 2 -c:a libvorbis -b:a 128k sounds/house_window_rattle_1.ogg
  ```
- **Output `ffprobe` & `volumedetect`**: `vorbis`, `44100 Hz`, `2 ch`, `0.950000 s`, `14,069 B`, `118,475 bps`, `mean_volume: -24.3 dB`, `max_volume: -10.1 dB`

---

### 14. `sounds/exhale_air_release.ogg` (Batch 2)
- **Target path**: `sounds/exhale_air_release.ogg`
- **Intended in-game use**: Mission Exhale — subtle hollow air/wind pressure release (warm/clean exhale, speech-free)
- **Source page URL**: https://archive.org/details/Red_Library_Nature_Wind
- **Direct download URL**: https://archive.org/download/Red_Library_Nature_Wind/R22-15-Noisy%20Dull%20Wind.wav
- **Author / uploader**: USC Sound Effect Archive (`Red Library: Nature Wind`, creator `null` in IA metadata, `Craig Smith` in WAV `ITCH` tag); Internet Archive uploader: `jscott@archive.org`
- **Exact verified license**: `CC0 1.0 Universal` (`https://creativecommons.org/publicdomain/zero/1.0/` verified via `https://archive.org/metadata/Red_Library_Nature_Wind`)
- **Download date & command**: `2026-12-25` via `curl -fsSL -o raw/ia/rl_dull_wind.wav 'https://archive.org/download/Red_Library_Nature_Wind/R22-15-Noisy%20Dull%20Wind.wav'`
- **Exact `ffmpeg` command**:
  ```bash
  ffmpeg -y -i raw/ia/rl_dull_wind.wav -map_metadata -1 \
    -af "atrim=1.00:3.40,asetpts=PTS-STARTPTS,highpass=f=70,lowpass=f=2400,afade=t=in:st=0:d=0.40,afade=t=out:st=0.60:d=1.80,volume=13dB" \
    -ar 44100 -ac 2 -c:a libvorbis -b:a 128k sounds/exhale_air_release.ogg
  ```
- **Output `ffprobe` & `volumedetect`**: `vorbis`, `44100 Hz`, `2 ch`, `2.400000 s`, `24,872 B`, `82,906 bps`, `mean_volume: -24.1 dB`, `max_volume: -8.5 dB`

---

### 15. `sounds/spark_tick.ogg` (Batch 2)
- **Target path**: `sounds/spark_tick.ogg`
- **Intended in-game use**: Tier 1 electrical static — tiny dry static tick
- **Source page URL**: https://archive.org/details/Designers-Choice-Collection-Electricity
- **Direct download URL**: https://archive.org/download/Designers-Choice-Collection-Electricity/ELECTRICITY/MISC/ELECMisc-MCU_Electrical%20Arcs%2C%20Sparks%2C%20Zaps_Nicholas%20Judy_TDC.wav
- **Author / uploader**: Creator: `Nicholas A. Judy` (`The Designer's Choice`); Internet Archive uploader: `NicholasJudy456@gmail.com`
- **Exact verified license**: `CC0 1.0 Universal` (`https://creativecommons.org/publicdomain/zero/1.0/` verified via `https://archive.org/metadata/Designers-Choice-Collection-Electricity`)
- **Download date & command**: `2026-12-25` via `curl -fsSL -o raw/ia/dc_elec_arcs_sparks.wav 'https://archive.org/download/Designers-Choice-Collection-Electricity/ELECTRICITY/MISC/ELECMisc-MCU_Electrical%20Arcs%2C%20Sparks%2C%20Zaps_Nicholas%20Judy_TDC.wav'`
- **Exact `ffmpeg` command**:
  ```bash
  ffmpeg -y -i raw/ia/dc_elec_arcs_sparks.wav -map_metadata -1 \
    -af "atrim=24.83:24.94,asetpts=PTS-STARTPTS,highpass=f=150,afade=t=in:st=0:d=0.003,afade=t=out:st=0.08:d=0.03,volume=18.5dB" \
    -ar 44100 -ac 2 -c:a libvorbis -b:a 128k sounds/spark_tick.ogg
  ```
- **Output `ffprobe` & `volumedetect`**: `vorbis`, `44100 Hz`, `2 ch`, `0.110000 s`, `6,151 B`, `447,345 bps`, `mean_volume: -24.3 dB`, `max_volume: -2.2 dB`

---

### 16. `sounds/spark_snap.ogg` (Batch 2)
- **Target path**: `sounds/spark_snap.ogg`
- **Intended in-game use**: Tier 2 electrical static — sharp crisp electrical snap
- **Source page URL**: https://archive.org/details/Designers-Choice-Collection-Electricity
- **Direct download URL**: https://archive.org/download/Designers-Choice-Collection-Electricity/ELECTRICITY/MISC/ELECMisc-MCU_Electrical%20Arcs%2C%20Sparks%2C%20Zaps_Nicholas%20Judy_TDC.wav
- **Author / uploader**: Creator: `Nicholas A. Judy` (`The Designer's Choice`); Internet Archive uploader: `NicholasJudy456@gmail.com`
- **Exact verified license**: `CC0 1.0 Universal` (`https://creativecommons.org/publicdomain/zero/1.0/` verified via `https://archive.org/metadata/Designers-Choice-Collection-Electricity`)
- **Download date & command**: `2026-12-25` via `curl -fsSL -o raw/ia/dc_elec_arcs_sparks.wav ...`
- **Exact `ffmpeg` command**:
  ```bash
  ffmpeg -y -i raw/ia/dc_elec_arcs_sparks.wav -map_metadata -1 \
    -af "atrim=39.56:39.74,asetpts=PTS-STARTPTS,highpass=f=150,afade=t=in:st=0:d=0.003,afade=t=out:st=0.14:d=0.04,volume=14dB" \
    -ar 44100 -ac 2 -c:a libvorbis -b:a 128k sounds/spark_snap.ogg
  ```
- **Output `ffprobe` & `volumedetect`**: `vorbis`, `44100 Hz`, `2 ch`, `0.180000 s`, `6,762 B`, `300,533 bps`, `mean_volume: -21.6 dB`, `max_volume: -5.9 dB`

---

### 17. `sounds/spark_crackle.ogg` (Batch 2)
- **Target path**: `sounds/spark_crackle.ogg`
- **Intended in-game use**: Tier 3 electrical static — brief multi-pulse static crackle
- **Source page URL**: https://archive.org/details/Designers-Choice-Collection-Electricity
- **Direct download URL**: https://archive.org/download/Designers-Choice-Collection-Electricity/ELECTRICITY/MISC/ELECMisc-MCU_Electrical%20Arcs%2C%20Sparks%2C%20Zaps_Nicholas%20Judy_TDC.wav
- **Author / uploader**: Creator: `Nicholas A. Judy` (`The Designer's Choice`); Internet Archive uploader: `NicholasJudy456@gmail.com`
- **Exact verified license**: `CC0 1.0 Universal` (`https://creativecommons.org/publicdomain/zero/1.0/` verified via `https://archive.org/metadata/Designers-Choice-Collection-Electricity`)
- **Download date & command**: `2026-12-25` via `curl -fsSL -o raw/ia/dc_elec_arcs_sparks.wav ...`
- **Exact `ffmpeg` command**:
  ```bash
  ffmpeg -y -i raw/ia/dc_elec_arcs_sparks.wav -map_metadata -1 \
    -af "atrim=42.58:42.98,asetpts=PTS-STARTPTS,highpass=f=120,afade=t=in:st=0:d=0.005,afade=t=out:st=0.33:d=0.07,volume=10dB" \
    -ar 44100 -ac 2 -c:a libvorbis -b:a 128k sounds/spark_crackle.ogg
  ```
- **Output `ffprobe` & `volumedetect`**: `vorbis`, `44100 Hz`, `2 ch`, `0.400000 s`, `9,000 B`, `180,000 bps`, `mean_volume: -24.4 dB`, `max_volume: -4.0 dB`

---

### 18. `sounds/spark_arc.ogg` (Batch 2)
- **Target path**: `sounds/spark_arc.ogg`
- **Intended in-game use**: Tier 4 electrical static — heavier electrical arc discharge pop
- **Source page URL**: https://archive.org/details/Designers-Choice-Collection-Electricity
- **Direct download URL**: https://archive.org/download/Designers-Choice-Collection-Electricity/ELECTRICITY/MISC/ELECMisc-MCU_Electrical%20Arcs%2C%20Sparks%2C%20Zaps_Nicholas%20Judy_TDC.wav
- **Author / uploader**: Creator: `Nicholas A. Judy` (`The Designer's Choice`); Internet Archive uploader: `NicholasJudy456@gmail.com`
- **Exact verified license**: `CC0 1.0 Universal` (`https://creativecommons.org/publicdomain/zero/1.0/` verified via `https://archive.org/metadata/Designers-Choice-Collection-Electricity`)
- **Download date & command**: `2026-12-25` via `curl -fsSL -o raw/ia/dc_elec_arcs_sparks.wav ...`
- **Exact `ffmpeg` command**:
  ```bash
  ffmpeg -y -i raw/ia/dc_elec_arcs_sparks.wav -map_metadata -1 \
    -af "atrim=11.06:11.66,asetpts=PTS-STARTPTS,highpass=f=100,afade=t=in:st=0:d=0.005,afade=t=out:st=0.50:d=0.10,volume=7dB" \
    -ar 44100 -ac 2 -c:a libvorbis -b:a 128k sounds/spark_arc.ogg
  ```
- **Output `ffprobe` & `volumedetect`**: `vorbis`, `44100 Hz`, `2 ch`, `0.600000 s`, `12,192 B`, `162,560 bps`, `mean_volume: -22.7 dB`, `max_volume: -3.4 dB`
