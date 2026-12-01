#!/usr/bin/env bash
# 관리자 문서 전용 HTTPS 인증서를 현재 LAN IP에 맞춰 만든다.
set -eu
cd "$(dirname "$0")/.."

if [[ $# -ne 1 ]]; then
    echo "사용법: bash scripts/setup-docs-lan-tls.sh <LAN IPv4 주소>" >&2
    exit 2
fi

python3 - "$1" <<'PY'
from ipaddress import IPv4Address, IPv4Network
from pathlib import Path
import os
import subprocess
import sys
import tempfile

try:
    address = IPv4Address(sys.argv[1])
except ValueError:
    sys.exit("숫자로 된 IPv4 주소를 지정하세요.")
lan_networks = ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")
if not any(address in IPv4Network(network) for network in lan_networks):
    sys.exit("이 스크립트에는 현재 기기의 사설 LAN 주소를 지정하세요.")

os.umask(0o077)
target = Path(".sbe-local-tls-docs")
if target.exists() or target.is_symlink():
    sys.exit("인증서 디렉터리가 이미 있습니다. 재발급이 필요하면 기존 디렉터리를 옮긴 뒤 실행하세요.")

def openssl(folder, *args):
    subprocess.run(["openssl", *args], cwd=folder, check=True)

# CA 개인 키는 인증서를 발급하는 동안만 임시 디렉터리에 둔다.
with tempfile.TemporaryDirectory(prefix="sbe-docs-ca-") as authority:
    with tempfile.TemporaryDirectory(prefix=".sbe-local-tls-docs-", dir=".") as output:
        ca = Path(authority).resolve()
        result = Path(output).resolve()
        extensions = ca / "server.cnf"
        extensions.write_text(
            "basicConstraints=critical,CA:FALSE\n"
            "keyUsage=critical,digitalSignature\n"
            "extendedKeyUsage=serverAuth\n"
            f"subjectAltName=IP:{address}\n",
            encoding="ascii",
        )
        openssl(ca, "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", "ca-key.pem")
        openssl(ca, "req", "-new", "-x509", "-sha256", "-days", "397", "-key", "ca-key.pem",
                "-subj", "/CN=SBE Docs Local CA", "-addext", "basicConstraints=critical,CA:TRUE,pathlen:0",
                "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-out", str(result / "ca.pem"))
        openssl(result, "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", "key.pem")
        openssl(result, "req", "-new", "-sha256", "-key", "key.pem",
                "-subj", f"/CN={address}", "-out", str(ca / "server.csr"))
        openssl(result, "x509", "-req", "-sha256", "-days", "365", "-in", str(ca / "server.csr"),
                "-CA", "ca.pem", "-CAkey", str(ca / "ca-key.pem"), "-CAcreateserial",
                "-extfile", str(extensions), "-out", "cert.pem")
        openssl(result, "verify", "-CAfile", "ca.pem", "-purpose", "sslserver", "cert.pem")
        target.mkdir(mode=0o700)
        for filename in ("ca.pem", "cert.pem", "key.pem"):
            (result / filename).replace(target / filename)

print("접속 기기에 신뢰할 인증서로 가져올 파일: .sbe-local-tls-docs/ca.pem")
PY
