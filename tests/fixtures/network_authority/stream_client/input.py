"""Generate one bounded Dawn recording script for the fixed test image."""
import argparse
import hashlib
import json
from pathlib import Path

def commands(upload=False):
    image=Path(__file__).with_name("upload-client.fixture" if upload else "stream-client.fixture").read_bytes()
    if not 0 < len(image) <= 65536:
        raise ValueError("the fixed image exceeds the Dawn fs import limit of 65536 bytes")
    begin=f"fs import begin stream-client {len(image)} {hashlib.sha256(image).hexdigest()}"
    chunks=[f"fs import chunk {i} {image[i:i+96].hex()}" for i in range(0,len(image),96)]
    middle=(len(chunks)+1)//2
    return [[begin,*chunks[:middle]],[*chunks[middle:],"fs import finish"]]

if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("part", type=int, choices=(1,2))
    parser.add_argument("--upload",action="store_true")
    args=parser.parse_args()
    rows=[]
    for line in commands(args.upload)[args.part-1]:
        rows.extend([{"op":"text","text":line},{"op":"key","chord":["ret"]},{"op":"wait","ms":140}])
    print(json.dumps({"version":1,"steps":rows}))
