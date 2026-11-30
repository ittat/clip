#!/usr/bin/env python3
"""音乐节拍检测（numpy 谱通量 + 自相关）：给 clip 入库管线的 music 分析。

用法: music_beats.py <音频> <out.json>
  输出 JSON 写进 out.json：
    {"bpm": 120, "confidence": 8.3, "first_bar_s": 0.5, "duration_s": 32.0}
  bpm 为 null 表示检测不到周期（此时 confidence 为 0.0，first_bar_s 仍可能有值）。
  出错时 out.json 里写 {"error": "..."}，退出码 1。

做法（只用 numpy，不用 scipy/librosa）：
  ffmpeg 转 16k 单声道 → STFT 幅度谱 → 谱通量（spectral flux）起始强度包络
  → 自相关，在 60–180 BPM 范围内找峰 → BPM；
  置信度 confidence = 自相关峰值 / 该范围内自相关值的中位数（相对值）；
  first_bar = 第一个超过包络中位数 + 2×MAD 的起始峰时间；
  meter 固定 4/4（拍号检测超出范围）；bars 由 Rust 侧按
  floor((总时长 - first_bar) / (60/bpm*4)) 算，不足 1 个小节时为 1。

确定性：同一文件同一输出。STFT 窗长/步长是写死的常量（见下），不读时钟、
不读随机数。临时文件用固定名（out.json + 后缀），跑完删除。
"""
import argparse
import json
import os
import subprocess
import sys
import wave

import numpy as np

# --- 固定常量（确定性：写死，不随输入变）---
SR = 16000          # ffmpeg 重采样目标采样率（与 whisper_asr.py 同款）
NFFT = 2048         # STFT 窗长（128 ms @ 16k）
HOP = 256           # STFT 步长（16 ms @ 16k，帧率 62.5 fps）
BPM_MIN = 60        # 检测范围下限
BPM_MAX = 180       # 检测范围上限
OCTAVE_RATIO = 0.5  # 八度修正阈值：半滞后处的峰达到主峰一半时取快速（见 detect_bpm）
# 帧率 = SR / HOP = 62.5；拍周期（帧）= 60 * 帧率 / bpm，
# 故 bpm 60 → 62.5 帧，bpm 180 → 约 20.8 帧。


def load_mono_16k(path):
    """ffmpeg 转 16k 单声道 wav（whisper_asr.py 同款做法），读成 float32 数组。"""
    tmp = path + ".16k.wav"
    subprocess.run(
        ["ffmpeg", "-y", "-v", "error", "-i", path,
         "-ar", str(SR), "-ac", "1", tmp],
        check=True,
    )
    try:
        with wave.open(tmp) as w:
            n = w.getnframes()
            audio = np.frombuffer(w.readframes(n), dtype=np.int16).astype(np.float32) / 32768.0
    finally:
        if os.path.exists(tmp):
            os.remove(tmp)
    return audio


def spectral_flux(audio):
    """短时傅里叶幅度谱 → 谱通量包络（每帧一个值，帧率 SR/HOP）。

    分块算 rfft，只保留上一帧的幅度谱算差分，避免长音频一次占几百 MB。
    """
    win = np.hanning(NFFT).astype(np.float32)
    n = len(audio)
    if n < NFFT:
        audio = np.pad(audio, (0, NFFT - n))
        n = len(audio)
    n_frames = 1 + (n - NFFT) // HOP
    flux = np.empty(n_frames, dtype=np.float64)
    # 首帧与“静音”比（文件从无声开始，第一拍就是起始峰；否则文件开头
    # 的第一拍永远没有通量，会把 first_bar 推迟一拍）。
    prev_mag = np.zeros(NFFT // 2 + 1, dtype=np.float64)
    block = 4096  # 每批帧数：只影响内存，不影响结果
    for start in range(0, n_frames, block):
        end = min(start + block, n_frames)
        idx = np.arange(start, end)[:, None] * HOP + np.arange(NFFT)[None, :]
        frames = audio[idx] * win
        mag = np.abs(np.fft.rfft(frames, axis=1)).astype(np.float64)
        diff = np.diff(np.vstack([prev_mag[None, :], mag]), axis=0)
        flux[start:end] = np.sum(np.maximum(diff, 0.0), axis=1)
        prev_mag = mag[-1]
    return flux


def autocorr(x):
    """FFT 自相关（x 须已去均值）；返回与 x 等长的非负滞后部分。"""
    n = len(x)
    nfft = 1 << int(np.ceil(np.log2(2 * n)))
    f = np.fft.rfft(x, nfft)
    ac = np.fft.irfft(f * np.conj(f), nfft)[:n]
    return ac


def detect_bpm(flux):
    """自相关找峰 → (bpm 或 None, confidence)。

    自相关不去均值、按零滞后归一化（合同写法：confidence = 峰值 /
    该范围内自相关值的中位数，相对值）。去均值会让中位数落在 0 附近
    甚至为负，峰值/中位数失去意义——实测 click 轨的中位数为 -0.11。
    中位数 <= 0 时（包络极稀疏、峰以外几乎无相关）峰的突出程度已到顶，
    置信度记为上限 100.0，不报一个除以接近 0 的数得出的天文数字；
    中位数 > 0 时比值同样封顶 100.0。

    八度修正（OCTAVE_RATIO）：峰在滞后 L 处，若 L/2 处也有峰且不低于
    峰值的一半，取更快的速度。底鼓每拍 + 军鼓隔拍的常见鼓组会让 2 倍
    滞后（半速）更高——实测 120 BPM 合成乐队：滞后 62（60 BPM）0.878、
    滞后 31（120 BPM）0.670，不修会报 60。反向误判（真 60 BPM 但八分
    音符很强时报 120）仍可能发生，列为未决。
    """
    ac = autocorr(flux)
    if ac[0] <= 0:
        return None, 0.0
    ac = ac / ac[0]
    frame_rate = SR / HOP
    lag_min = int(np.ceil(60.0 * frame_rate / BPM_MAX))
    lag_max = int(np.floor(60.0 * frame_rate / BPM_MIN))
    lag_max = min(lag_max, len(ac) - 2)
    if lag_max <= lag_min:
        return None, 0.0
    seg = ac[lag_min:lag_max + 1]
    med = float(np.median(seg))
    k = int(np.argmax(seg)) + lag_min
    peak = float(ac[k])
    if peak <= 0:
        return None, 0.0
    # 八度修正：只在半滞后仍在搜索范围内时查。
    half = k / 2.0
    if half >= lag_min:
        lo = max(lag_min, int(np.floor(half)) - 1)
        hi = min(lag_max, int(np.ceil(half)) + 1)
        hk = lo + int(np.argmax(ac[lo:hi + 1]))
        if float(ac[hk]) >= OCTAVE_RATIO * peak:
            k, peak = hk, float(ac[hk])
    confidence = peak / med if med > 0 else 100.0
    confidence = min(confidence, 100.0)
    # 抛物线插值，取亚帧精度的峰位置（120 BPM 的拍周期是 31.25 帧，
    # 只取整数滞后会在 117 与 121 之间跳）。
    y0, y1, y2 = float(ac[k - 1]), float(ac[k]), float(ac[k + 1])
    denom = y0 - 2.0 * y1 + y2
    delta = 0.5 * (y0 - y2) / denom if denom != 0 else 0.0
    delta = max(-0.5, min(0.5, delta))
    lag = k + delta
    bpm = int(round(60.0 * frame_rate / lag))
    bpm = max(BPM_MIN, min(BPM_MAX, bpm))
    return bpm, confidence


def first_onset(flux):
    """第一个超过包络中位数 + 2×MAD 的起始峰时间（秒），没有返回 None。

    起始峰 = 包络的局部极大值（>= 左邻、> 右邻，首尾帧单独处理）。
    时间取窗中心（帧 i 覆盖 [i*HOP, i*HOP+NFFT)，中心在 +NFFT/2 处），
    否则起始峰会系统性地提前最多一个窗长（128 ms）。
    """
    if len(flux) == 0:
        return None
    med = float(np.median(flux))
    mad = float(np.median(np.abs(flux - med)))
    thresh = med + 2.0 * mad
    for i, v in enumerate(flux):
        if v <= thresh:
            continue
        left = flux[i - 1] if i > 0 else -np.inf
        right = flux[i + 1] if i + 1 < len(flux) else -np.inf
        if v >= left and v > right:
            return float((i * HOP + NFFT // 2) / SR)
    return None


def analyze(path):
    audio = load_mono_16k(path)
    duration_s = len(audio) / SR
    flux = spectral_flux(audio)
    bpm, confidence = detect_bpm(flux)
    return {
        "bpm": bpm,
        "confidence": confidence,
        "first_bar_s": first_onset(flux),
        "duration_s": duration_s,
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("audio")
    ap.add_argument("out")
    args = ap.parse_args()
    try:
        result = analyze(args.audio)
    except Exception as e:  # noqa: BLE001 - 助手脚本：任何失败都写进 out.json
        with open(args.out, "w", encoding="utf-8") as f:
            json.dump({"error": f"{type(e).__name__}：{e}"}, f, ensure_ascii=False)
        print(f"节拍检测失败：{type(e).__name__}：{e}", file=sys.stderr)
        return 1
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False)
    print(f"节拍检测完成：bpm={result['bpm']} confidence={result['confidence']:.2f} "
          f"first_bar={result['first_bar_s']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
