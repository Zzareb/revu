#!/usr/bin/env bash
# Builds the demo repository: a tiny shop with changes "from the agent".
set -e
D=/tmp/demo/shop
rm -rf "$D"; mkdir -p "$D"; cd "$D"
git init -q -b main; git config user.email dev@example.com; git config user.name dev
cat > cart.py <<'PY'
from dataclasses import dataclass


@dataclass
class Item:
    name: str
    price: float
    qty: int = 1


def subtotal(items):
    return sum(i.price * i.qty for i in items)


def total(items, tax_rate=0.2):
    s = subtotal(items)
    return round(s * (1 + tax_rate), 2)


def describe(items):
    lines = [f"{i.qty} x {i.name}" for i in items]
    return "\n".join(lines)
PY
git add . && git commit -qm "cart"
cat > cart.py <<'PY'
from dataclasses import dataclass


@dataclass
class Item:
    name: str
    price: float
    qty: int = 1


def subtotal(items):
    print("DEBUG subtotal", items)
    return sum(i.price * i.qty for i in items)


def total(items, tax_rate=0.2, coupon=None):
    s = subtotal(items)
    if coupon == "WELCOME10":
        s = s * 0.9
    return round(s * (1 + tax_rate), 2)


def describe(items):
    lines = [f"{i.qty} x {i.name} @ {i.price:.2f}" for i in items]
    return "\n".join(lines)
PY
cat > test_cart.py <<'PY'
from cart import Item, total


def test_coupon():
    assert total([Item("tea", 10.0)], coupon="WELCOME10") == 10.8
PY
