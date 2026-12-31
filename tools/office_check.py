"""Windows-only smoke test. Uses two local synthetic speakers, never the microphone."""
import array
import json
import math
from pathlib import Path
import random
import re
import subprocess
import tempfile
import wave

ROOT = Path(__file__).resolve().parent.parent
EXE = ROOT / "target/release/flowlocal.exe"
SENTENCE = "Please move the design review to Friday morning."

def synthesize(directory):
    script = r"""
    $ErrorActionPreference = 'Stop'
    Add-Type -AssemblyName System.Speech
    foreach ($row in @(
        @('ref','David','I am reading this short passage to set up my personal voice profile for office dictation today.'),
        @('user','David','Please move the design review to Friday morning.'),
        @('other','Zira','The customer wants a refund for the blue jacket.')
    )) {
        $s = New-Object System.Speech.Synthesis.SpeechSynthesizer
        $s.SelectVoice("Microsoft $($row[1]) Desktop")
        $s.SetOutputToWaveFile("$PWD\$($row[0]).wav",[System.Speech.AudioFormat.SpeechAudioFormatInfo]::new(16000,16,1))
        $s.Speak($row[2])
        $s.Dispose()
    }
    """
    subprocess.run(["powershell.exe", "-NoProfile", "-Command", script], cwd=directory, check=True)


def normalized(path):
    with wave.open(str(path)) as wav:
        samples = array.array("h", wav.readframes(wav.getnframes()))
    rms = math.sqrt(sum(x*x for x in samples) / len(samples))
    return [x / rms for x in samples]


def fixtures(directory):
    synthesize(directory)
    a, b = (normalized(directory / name) for name in ["user.wav", "other.wav"])
    n = max(len(a), len(b))
    a.extend([0] * (n - len(a)))
    b.extend([0] * (n - len(b)))
    rng = random.Random(37)
    # Approximate low room hum, broadband hiss and irregular key impacts.
    noise = [0.0015 * math.sin(2 * math.pi * 110 * i / 16000) +
             rng.gauss(0, 0.00045) for i in range(n)]
    for i in range(900, n - 500, 3901):
        for k in range(480):
            noise[i+k] += 0.012 * rng.uniform(-1, 1) * math.exp(-k / 95)
    cases = {
        "soft": (.003, 0, 0), "faint": (.0004, 0, 0),
        "equal": (.003, .003, 0), "louder": (.003, .006, 0),
        "otheronly": (0, .006, 0), "noise": (0, 0, 1),
        "office": (.003, .006, 1), "silence": (0, 0, 0),
    }
    out = directory / "cases"
    out.mkdir()
    for name, (g, h, z) in cases.items():
        with wave.open(str(out / (name + ".wav")), "wb") as wav:
            wav.setparams((1, 2, 16000, 0, "NONE", "NONE"))
            pcm = array.array("h", (round(32767 * (g*x+h*y+z*w)) for x,y,w in zip(a,b,noise)))
            wav.writeframes(pcm.tobytes())
    return {name+".wav": SENTENCE if g else "" for name, (g, _, _) in cases.items()}


def words(text):
    return re.findall("[a-z]+", text.lower())


def main():
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        expected = fixtures(directory)
        result = subprocess.run([EXE, "--bench-office", directory / "cases",
                                 "--voice-sample", directory / "ref.wav"],
                                stdout=subprocess.PIPE, check=True)
        failures = []
        for line in result.stdout.splitlines():
            if not line.startswith(b"{"):
                continue
            row = json.loads(line)
            print(row, flush=True)
            target = expected.pop(row["file"])
            if words(row["text"]) != words(target) or row["accepted"] != bool(target):
                failures.append(row["file"])
        if failures or expected:
            raise SystemExit(f"Failed {failures}, missing {list(expected)}")


if __name__ == "__main__":
    main()
