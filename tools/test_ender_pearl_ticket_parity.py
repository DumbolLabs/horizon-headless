#!/usr/bin/env python3
"""A live pearl keeps its distant chunk ticking, against vanilla's dedicated server.

Alice joins a flat world, summons a slow, no-gravity pearl owned by her in a
repeating command-block chunk, and leaves the chunk. The command block counts
ticks. After more than the 40-tick pearl-ticket timeout, Alice checks that the
pearl still exists and that the chunk kept ticking. The scenario runs against
vanilla and Horizon using the same world and a vanilla-protocol client.
"""
import hashlib
import sys
import uuid

try:
    from . import test_locator_bar_parity as locator
except ImportError:
    import test_locator_bar_parity as locator

NAME = 'ender-pearl-ticket-parity'
locator.PROPERTIES = dict(
    locator.PROPERTIES, **{'server-ip': '127.0.0.1', 'enable-command-block': 'true'}
)

X = Z = 1032  # chunk (64, 64), well away from world spawn
OWNER_UUID = uuid.UUID(
    bytes=hashlib.md5(b'OfflinePlayer:Alice').digest(), version=3)
OWNER = []
for shift in (96, 64, 32, 0):
    part = (OWNER_UUID.int >> shift) & 0xffffffff
    OWNER.append(part if part < 0x80000000 else part - 0x100000000)
OWNER_NBT = ','.join(map(str, OWNER))

SCRIPT = [
    ('load-target', [
        'chat on',
        'cmd Alice scoreboard objectives add pearl_ticks dummy',
        f'cmd Alice tp @s {X + 0.5} 100 {Z + 0.5}',
        # Keep the destination loaded while Alice's player ticket catches up.
        f'cmd Alice forceload add {X} {Z}',
    ]),
    # This separate step waits 120 server ticks. Every setup command is also
    # guarded by `if loaded`, so teleport success alone never authorizes it.
    ('prepare', [
        f'cmd Alice execute if loaded {X} 100 {Z} run forceload remove {X} {Z}',
        f'cmd Alice execute if loaded {X} 100 {Z} run setblock {X} 100 {Z} '
        'repeating_command_block[facing=up]{auto:1b,Command:"scoreboard players add #ticks pearl_ticks 1"}',
        f'cmd Alice execute if loaded {X} 100 {Z} run summon minecraft:ender_pearl '
        f'{X + 0.5} 101.5 {Z + 0.5} '
        f'{{NoGravity:1b,Motion:[0.01d,0d,0d],Owner:[I;{OWNER_NBT}],Tags:["ticket-pearl"]}}',
    ]),
    ('leave', [
        'cmd Alice tp @s 3000.5 100 3000.5',
        'cmd Alice scoreboard players set #ticks pearl_ticks 0',
    ]),
    # The oracle records system chat; tellraw delivers markers as system messages.
    ('check', [
        'cmd Alice execute if entity @e[tag=ticket-pearl,limit=1] run tellraw @s {"text":"PEARL_ALIVE"}',
        'cmd Alice execute if score #ticks pearl_ticks matches 100.. run tellraw @s {"text":"PEARL_CHUNK_TICKED"}',
        'cmd Alice execute unless score #ticks pearl_ticks matches 100.. run tellraw @s {"text":"PEARL_CHUNK_STOPPED"}',
    ]),
]


def shown(lines):
    """The stable outcomes, independent of how many ticks the servers ran."""
    return [marker for marker in ('PEARL_ALIVE', 'PEARL_CHUNK_TICKED', 'PEARL_CHUNK_STOPPED')
            if any('step=check chat' in line and marker in line for line in lines)]


def check(vanilla, _):
    if 'PEARL_ALIVE' not in vanilla:
        return 'vanilla did not keep the pearl alive'
    if 'PEARL_CHUNK_TICKED' not in vanilla:
        return 'vanilla did not keep the pearl chunk ticking after the owner left'
    return None


def main():
    lines = locator.one_player(
        NAME,
        SCRIPT,
        shown,
        check,
        'A pearl-owned chunk remains entity-ticking after its owner leaves for longer than the ender-pearl ticket '
        'timeout.',
        step_seconds=6.0,
    )
    print(f'ender-pearl ticket: {len(lines)} lines identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
