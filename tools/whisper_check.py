"""Evaluate Private Whisper mode on public, real whispered speech.
Downloads a subset of Malfaro43/whisperedAudio-benchmark to ignored target/.
Neither the microphone nor the user's enrollment is used.
"""
import csv
import io
import json
from pathlib import Path
import re
import subprocess
import sys
from urllib.request import urlopen

import soundfile as sf

ROOT = Path(__file__).resolve().parents[1]
BASE = "https://huggingface.co/datasets/Malfaro43/whisperedAudio-benchmark/resolve/f39f747149951c55d401c25b1a68819f93295912/"
CACHE = ROOT / "target/whisper-check"
PROFILE = "ex01_whisper_00374.wav"
TARGETS = ("00079", "00134", "00233", "00332", "00085", "00367", "00199", "00177")


def prepare():
    cases = CACHE / "clips"
    cases.mkdir(parents=True, exist_ok=True)
    manifest = CACHE / "benchmark.csv"
    if not manifest.exists():
        manifest.write_bytes(urlopen(BASE + "benchmark.csv", timeout=60).read())
    reference = {}
    other = {}
    with manifest.open(encoding="utf-8") as f:
        for row in csv.DictReader(f):
            name = Path(row["audio"]).name
            speaker = name[:4]
            if "ex01_whisper_" in name and any(n in name for n in TARGETS):
                reference[name] = row["text"]
            elif speaker in ("ex02", "ex03", "ex04") and row["task"] == "2" and other.get(speaker, 0) < 3:
                other[speaker] = other.get(speaker, 0) + 1
                reference[name] = ""
            elif name == "ex01_default_00134.wav":
                reference[name] = ""
            elif name != PROFILE:
                continue
            path = (CACHE if name == PROFILE else cases) / name
            if not path.exists():
                with urlopen(BASE + "audio/" + name, timeout=60) as response:
                    data, rate = sf.read(io.BytesIO(response.read()))
                sf.write(path, data, rate)
    assert len(reference) == 34
    return reference


def words(text):
    return re.findall("[a-z0-9']+", text.lower())


def main():
    expected = prepare()
    if "--prepare-only" in sys.argv:
        return
    exe = ROOT / "target/release/flowlocal.exe"
    run = subprocess.run([exe, "--bench-private", CACHE / "clips", "--voice-sample", CACHE / PROFILE],
                         capture_output=True, check=True)
    totals = {}
    for line in run.stdout.splitlines():
        row = json.loads(line)
        name = row["file"]
        goal = expected.pop(name)
        group = "negative" if not goal else "bg10" if "bg10" in name else "bg25" if "bg25" in name else "clean"
        counts = totals.setdefault(group, {"clips": 0, "accepted": 0, "exact": 0})
        counts["clips"] += 1
        counts["accepted"] += int(row["accepted"])
        counts["exact"] += int(words(row["text"]) == words(goal))
        print(name, row["score"], row["text"])
    assert not expected
    print(json.dumps(totals, indent=2))
    if totals["negative"]["accepted"] or not totals["clean"]["exact"]:
        raise SystemExit("Unexpected speaker passed or no clean sentence matched")


if __name__ == "__main__":
    main()
