"""Validate private enrollment before creating any service files."""
from ipaddress import IPv4Address
from pathlib import Path
import re
import sys


def validate(address, members):
    ip = IPv4Address(address)
    if not ip.is_global or ip.is_multicast:
        raise ValueError("expected a public unicast IPv4 address")
    rows = Path(members).read_text(encoding="ascii").splitlines()
    if len(rows) < 2 or any(not re.fullmatch("[0-9a-fA-F]{64}", s) for s in rows):
        raise ValueError("need at least two client SHA256 fingerprints, one per line, no wildcard")
    if len({int(s[:14], 16) % 900000000 for s in rows}) != len(rows):
        raise ValueError("duplicate fingerprint or device code collision")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit("usage: check.py PUBLIC_IPV4 MEMBERS_FILE")
    try:
        validate(*sys.argv[1:])
    except (ValueError, OSError):
        sys.exit("Invalid public IPv4 or member list. Check format, duplicates and device codes.")
