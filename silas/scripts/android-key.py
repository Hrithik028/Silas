#!/usr/bin/env python3
"""Writes the Android app's signing keystore: android-key.py <out.p12>

Android installs an update only when it is signed like the installed app, so every release needs the same key and the
same certificate, byte for byte. Both are derived from SILAS_UPDATER_PRIVATE_KEY, the secret that already signs the
desktop updates, so there is no second secret to keep. Changing that secret, or anything in this file, means people
have to uninstall the app before they can install the next version.

SILAS_ANDROID_KEYSTORE_PASSWORD protects the file, which never leaves the build machine.
Needs cryptography 46 or later.
"""
import datetime
import os
import sys

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.kdf.hkdf import HKDF
from cryptography.hazmat.primitives.serialization import pkcs12

P256_ORDER = 0xFFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551


def signer(secret: str) -> tuple[ec.EllipticCurvePrivateKey, x509.Certificate]:
    wide = HKDF(algorithm=hashes.SHA256(), length=48, salt=None, info=b"silas android app signing key 1").derive(secret.strip().encode())
    key = ec.derive_private_key(int.from_bytes(wide, "big") % (P256_ORDER - 1) + 1, ec.SECP256R1())
    name = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, "Silas")])
    certificate = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(key.public_key())
        .serial_number(1)
        .not_valid_before(datetime.datetime(2026, 1, 1))
        .not_valid_after(datetime.datetime(2076, 1, 1))
        .sign(key, hashes.SHA256(), ecdsa_deterministic=True)
    )
    return key, certificate


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    secret = os.environ.get("SILAS_UPDATER_PRIVATE_KEY", "")
    if len(secret.strip()) < 64:
        sys.exit("SILAS_UPDATER_PRIVATE_KEY is missing.")
    key, certificate = signer(secret)
    password = os.environ["SILAS_ANDROID_KEYSTORE_PASSWORD"].encode()
    encryption = serialization.BestAvailableEncryption(password)
    with open(sys.argv[1], "wb") as out:
        out.write(pkcs12.serialize_key_and_certificates(b"silas", key, certificate, None, encryption))
    print("Certificate SHA-256:", certificate.fingerprint(hashes.SHA256()).hex())


if __name__ == "__main__":
    main()
