#!/usr/bin/env python3
"""OTIO round-trip 校验：导出的 .otio 能被 opentimelineio 读回，且内容与工程一致。

用法：
    python3 scripts/verify_otio.py <工程目录> [export.otio 路径]

    默认读 <工程目录>/build/export.otio，与 <工程目录>/build/timeline.json 逐项比对：
    全片时长、轨道名/类型/顺序、每条轨道上的片段与空隙（位置、时长、媒体入点、
    媒体地址、变速系数、origin 反向指针、补丁与属性）。

    需要 opentimelineio：pip install opentimelineio
    退出码 0 = 全部一致，1 = 有差异。
"""

import json
import sys
from pathlib import Path

try:
    import opentimelineio as otio
except ImportError:  # 本机 pip --user 装到了 HOME 下的 site-packages，不在默认搜索路径
    user_site = Path.home() / ".local" / "lib" / "python3.12" / "site-packages"
    if user_site.is_dir():
        sys.path.insert(0, str(user_site))
    import opentimelineio as otio

TOL_S = 1e-6  # 秒级容差：JSON 浮点来回的误差在 1e-12 量级，1e-6 已很宽松
FLICKS_PER_SECOND = 705_600_000


def seconds(flicks: int) -> float:
    return flicks / FLICKS_PER_SECOND


def fail(msg: str) -> None:
    print(f"MISMATCH: {msg}")
    sys.exit(1)


def main() -> None:
    if len(sys.argv) < 2:
        print(__doc__)
        sys.exit(2)
    project = Path(sys.argv[1])
    otio_path = Path(sys.argv[2]) if len(sys.argv) > 2 else project / "build" / "export.otio"
    timeline = json.loads((project / "build" / "timeline.json").read_text())
    tl = otio.adapters.read_from_file(str(otio_path))

    if tl.name != project.name:
        fail(f"时间线名 {tl.name!r} != 工程目录名 {project.name!r}")
    if abs(tl.duration().to_seconds() - seconds(timeline["duration"])) > TOL_S:
        fail(f"全片时长 {tl.duration().to_seconds()}s != {seconds(timeline['duration'])}s")

    expected_tracks = [("V1", "Video"), ("V2", "Video"), ("A1", "Audio"), ("A2", "Audio")]
    tracks = list(tl.tracks)
    if len(tracks) != len(expected_tracks):
        fail(f"轨道数 {len(tracks)} != {len(expected_tracks)}")
    n_clips = 0
    for (want_name, want_kind), track in zip(expected_tracks, tracks):
        if track.name != want_name:
            fail(f"轨道名 {track.name!r} != {want_name!r}")
        want_kind_enum = getattr(otio.schema.TrackKind, want_kind)
        if track.kind != want_kind_enum:
            fail(f"轨道 {want_name} 类型 {track.kind} != {want_kind}")

        # 期望的轨道内容：按 rec_in 排好序的片段，空段补 Gap，尾部补齐到全片时长
        clips = sorted(
            timeline["tracks"].get(want_name, []), key=lambda c: c["rec_in"]
        )
        expected = []
        cursor = 0
        for c in clips:
            if c["rec_out"] <= c["rec_in"]:
                continue
            if c["rec_in"] > cursor:
                expected.append(("Gap", seconds(c["rec_in"] - cursor)))
            expected.append(("Clip", c))
            cursor = max(cursor, c["rec_out"])
        if cursor < timeline["duration"]:
            expected.append(("Gap", seconds(timeline["duration"] - cursor)))

        children = list(track)
        if len(children) != len(expected):
            fail(f"轨道 {want_name} 子项数 {len(children)} != {len(expected)}")
        for child, (kind, want) in zip(children, expected):
            if kind == "Gap":
                if not isinstance(child, otio.schema.Gap):
                    fail(f"轨道 {want_name} 期望 Gap，实际 {type(child).__name__}")
                if abs(child.duration().to_seconds() - want) > TOL_S:
                    fail(f"轨道 {want_name} 空隙 {child.duration().to_seconds()}s != {want}s")
                continue
            if not isinstance(child, otio.schema.Clip):
                fail(f"轨道 {want_name} 期望 Clip，实际 {type(child).__name__}")
            n_clips += 1
            rng = child.range_in_parent()
            if child.name != want["id"]:
                fail(f"片段名 {child.name!r} != {want['id']!r}")
            if abs(rng.start_time.to_seconds() - seconds(want["rec_in"])) > TOL_S:
                fail(f"{want['id']} 起点 {rng.start_time.to_seconds()}s != {seconds(want['rec_in'])}s")
            if abs(rng.duration.to_seconds() - seconds(want["rec_out"] - want["rec_in"])) > TOL_S:
                fail(f"{want['id']} 时长 {rng.duration.to_seconds()}s != {seconds(want['rec_out'] - want['rec_in'])}s")
            sr = child.source_range
            if abs(sr.start_time.to_seconds() - seconds(want["src_in"])) > TOL_S:
                fail(f"{want['id']} 媒体入点 {sr.start_time.to_seconds()}s != {seconds(want['src_in'])}s")
            if abs(sr.duration.to_seconds() - seconds(want["rec_out"] - want["rec_in"])) > TOL_S:
                fail(f"{want['id']} source_range 时长 {sr.duration.to_seconds()}s != 时间线时长")
            ref = child.media_reference
            if ref.target_url != want["src"]:
                fail(f"{want['id']} 媒体地址 {ref.target_url!r} != {want['src']!r}")
            warps = [e for e in child.effects if isinstance(e, otio.schema.LinearTimeWarp)]
            if want["speed_ppm"] == 1_000_000:
                if warps:
                    fail(f"{want['id']} 等速片段不应有变速效果")
            else:
                if len(warps) != 1:
                    fail(f"{want['id']} 应有 1 个变速效果，实际 {len(warps)} 个")
                want_scalar = want["speed_ppm"] / 1_000_000
                if abs(warps[0].time_scalar - want_scalar) > 1e-9:
                    fail(f"{want['id']} 变速系数 {warps[0].time_scalar} != {want_scalar}")
            md = child.metadata
            if md.get("origin") != want["origin"]:
                fail(f"{want['id']} origin {md.get('origin')!r} != {want['origin']!r}")
            if md.get("speed_ppm") != want["speed_ppm"]:
                fail(f"{want['id']} metadata speed_ppm {md.get('speed_ppm')} != {want['speed_ppm']}")
            # otio 的 metadata 值是 AnyVector/AnyDictionary 包装，先转成普通 list/dict 再比
            if list(md.get("patches", [])) != want.get("patches", []):
                fail(f"{want['id']} patches {list(md.get('patches', []))} != {want.get('patches')}")
            if dict(md.get("attrs", {})) != want.get("attrs", {}):
                fail(f"{want['id']} attrs {dict(md.get('attrs', {}))} != {want.get('attrs')}")

    print(f"ROUND-TRIP OK：{otio_path} 读回一致，{len(expected_tracks)} 条轨道，{n_clips} 个片段，"
          f"全片 {tl.duration().to_seconds():.2f}s")


if __name__ == "__main__":
    main()
