#!/usr/bin/env python3
"""本地 ASR 转录（faster-whisper）：给 clip 重合成管线的反向检查与词时间对齐。

用法: whisper_asr.py <wav> <out.json> [--model small] [--language zh] [--vad]
  输出 JSON 写进 out.json：{"text": 全文, "words": [{"text","start","end"}], "model": ...}
  出错时 out.json 里写 {"error": "..."}，退出码 1。
  --language：转写语种，缺省 zh；"auto" 时 faster-whisper 自动检测
  （入库的 B-roll 语种不定，强制 zh 会把英文访谈转成中文幻觉词）。
  --vad：开 Silero VAD，只转写有语音的段（滤掉风声/噪声段的幻觉词）。

做法与 geo-base 的 backfill.py 同款：ffmpeg 转 16k 单声道 → numpy →
WhisperModel(model, device="cpu", compute_type="int8") →
transcribe(audio, language="zh", word_timestamps=True)。不用传 wav 路径给
模型（本机 faster-whisper 1.2.1 与 PyAV 有版本冲突，直接传路径会在
av.open(metadata_errors=...) 上报错；传 numpy 数组绕开解码）。
whisper 常出繁体字（數據/顯示），用 OpenCC 转简体再返回（与 backfill
的 align 同款；OpenCC 不可用时原样返回）。
"""
import argparse
import json
import os
import subprocess
import sys
import wave

import numpy as np


def transcribe(wav_path, model_size, language="zh", vad=False):
    tmp = wav_path + ".16k.wav"
    subprocess.run(
        ["ffmpeg", "-y", "-v", "error", "-i", wav_path,
         "-ar", "16000", "-ac", "1", tmp],
        check=True,
    )
    try:
        with wave.open(tmp) as w:
            n = w.getnframes()
            audio = np.frombuffer(w.readframes(n), dtype=np.int16).astype(np.float32) / 32768.0
    finally:
        if os.path.exists(tmp):
            os.remove(tmp)
    from faster_whisper import WhisperModel

    model = WhisperModel(model_size, device="cpu", compute_type="int8")
    lang = None if language == "auto" else language
    segments, _info = model.transcribe(
        audio, language=lang, word_timestamps=True, vad_filter=vad)
    try:
        from opencc import OpenCC

        t2s = OpenCC("t2s").convert
    except Exception:
        t2s = lambda s: s
    words = []
    text_parts = []
    for seg in segments:
        text_parts.append(seg.text)
        for wd in (seg.words or []):
            txt = t2s(wd.word).strip()
            if txt:
                words.append({"text": txt, "start": wd.start, "end": wd.end})
    return {
        "text": t2s("".join(text_parts)).strip(),
        "words": words,
        "model": model_size,
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("wav")
    ap.add_argument("out")
    ap.add_argument("--model", default="small")
    ap.add_argument("--language", default="zh")
    ap.add_argument("--vad", action="store_true")
    args = ap.parse_args()
    try:
        result = transcribe(args.wav, args.model, args.language, args.vad)
    except Exception as e:  # noqa: BLE001 - 助手脚本：任何失败都写进 out.json
        with open(args.out, "w", encoding="utf-8") as f:
            json.dump({"error": f"{type(e).__name__}：{e}"}, f, ensure_ascii=False)
        print(f"whisper 转录失败：{type(e).__name__}：{e}", file=sys.stderr)
        return 1
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False)
    print(f"whisper 转录完成：{len(result['words'])} 个词")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
