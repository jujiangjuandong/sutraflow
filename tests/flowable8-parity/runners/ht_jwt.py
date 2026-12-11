"""RS256 JWT minting for the HT probe suite — real bearer tokens for the
engine's OIDC-gated task API (SF03-C multi-identity probes).

Key material is throwaway, generated once per machine under /tmp via
`openssl` (no Python crypto deps). The public half is exposed as a JWKS
document the engine is configured with inline (`SUTRA_ADMIN_OIDC_JWKS`).
"""
import base64
import json
import subprocess
import time
from pathlib import Path

KEY_DIR = Path("/tmp/ht-probe-keys")
PRIV = KEY_DIR / "signing-key.pem"
KID = "ht-probe-1"
ISSUER = "https://ht-probe.invalid"
AUDIENCE = "sutra-ht"


def _b64url(raw: bytes) -> str:
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode()


def ensure_key() -> dict:
    """Generate the RSA key once; return its JWK (also the JWKS `keys[0]`)."""
    KEY_DIR.mkdir(parents=True, exist_ok=True)
    if not PRIV.exists():
        subprocess.run(
            ["openssl", "genrsa", "-out", str(PRIV), "2048"],
            check=True, capture_output=True)
    out = subprocess.run(
        ["openssl", "rsa", "-in", str(PRIV), "-modulus", "-noout"],
        check=True, capture_output=True, text=True).stdout.strip()
    modulus_hex = out.split("=", 1)[1]
    # RSA exponent is 65537 for openssl genrsa — encode as the JWK `e`.
    return {
        "kty": "RSA", "kid": KID, "use": "sig", "alg": "RS256",
        "n": _b64url(bytes.fromhex(modulus_hex)),
        "e": _b64url((65537).to_bytes(3, "big")),
    }


def jwks_json() -> str:
    return json.dumps({"keys": [ensure_key()]})


def mint(sub: str, *, groups=None, tenant=None, scope=None,
         extra_claims=None, ttl_s=3600, kid=KID) -> str:
    """Mint an RS256 JWT. `sub` is the caller identity; `groups`/`tenant` map to
    the ClaimsIdentityProvider's `groups`/`tenant` claims."""
    now = int(time.time())
    claims = {
        "iss": ISSUER, "aud": AUDIENCE, "iat": now, "exp": now + ttl_s,
        "sub": sub,
    }
    if groups is not None:
        claims["groups"] = groups
    if tenant is not None:
        claims["tenant"] = tenant
    if scope is not None:
        claims["scope"] = scope
    if extra_claims:
        claims.update(extra_claims)
    header = {"alg": "RS256", "typ": "JWT", "kid": kid}
    signing_input = f"{_b64url(json.dumps(header, separators=(',', ':')).encode())}." \
                    f"{_b64url(json.dumps(claims, separators=(',', ':')).encode())}"
    sig = subprocess.run(
        ["openssl", "dgst", "-sha256", "-sign", str(PRIV)],
        input=signing_input.encode(), check=True, capture_output=True).stdout
    return f"{signing_input}.{_b64url(sig)}"
