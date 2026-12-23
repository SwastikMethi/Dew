"""Download a pinned Parakeet model into the portable Freefall directory."""
import hashlib
import os
from pathlib import Path
import urllib.request

ROOT = Path(__file__).resolve().parents[2] / 'Freefall-Terra' / 'voice-models' / 'parakeet-v3'
REV = '96a516af41686ac16739edcdf3f3292d8cab5789'
FILES = {
    'config.json': 'git:02a773005666393de591dfd55230b778da1653d8',
    'vocab.txt': 'git:fc43e1c723e262df60b70e1919614417162d1fe2',
    'nemo128.onnx': 'a9fde1486ebfcc08f328d75ad4610c67835fea58c73ba57e3209a6f6cf019e9f',
    'decoder_joint-model.int8.onnx': 'eea7483ee3d1a30375daedc8ed83e3960c91b098812127a0d99d1c8977667a70',
    'encoder-model.int8.onnx': '6139d2fa7e1b086097b277c7149725edbab89cc7c7ae64b23c741be4055aff09',
}

def main():
    ROOT.mkdir(parents=True, exist_ok=True)
    for name, expected in FILES.items():
        target = ROOT / name
        if target.exists() and expected and hashlib.file_digest(target.open('rb'), 'sha256').hexdigest() == expected:
            continue
        temp = target.with_suffix(target.suffix + '.part')
        digest = hashlib.sha256()
        url = f'https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/{REV}/{name}'
        with urllib.request.urlopen(url, timeout=60) as source, temp.open('wb') as output:
            while chunk := source.read(1024 * 1024):
                output.write(chunk)
                digest.update(chunk)
        actual = digest.hexdigest()
        if expected.startswith('git:'):
            data = temp.read_bytes()
            actual = 'git:' + hashlib.sha1(f'blob {len(data)}\0'.encode() + data).hexdigest()
        if actual != expected:
            temp.unlink()
            raise ValueError(f'Hash mismatch for {name}')
        os.replace(temp, target)
        print(name, digest.hexdigest(), flush=True)

if __name__ == '__main__':
    main()
