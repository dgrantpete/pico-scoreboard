#!/usr/bin/env python3
"""What `publish-fw` writes beside a firmware image, without building one.

    python -m unittest discover -s tools -p "test_build.py"

Nothing here builds, signs, publishes or deploys, and nothing reads the
signing key. The sidecar is three values; these tests are about where the
third comes from and what `publish-fw` does when it is not there to be had.
The backend's half of the same contract is in
`backend/src/fw_update/handler.rs`, whose tests load a sidecar written exactly
as `fw_sidecar` writes it.

And what `usb-image` writes for a board's first flash, from stand-in bytes: the
file's framing, and what lands where in flash.
"""

import json
import re
import struct
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).parent))

import build  # noqa: E402


class HardwareFormatVersion(unittest.TestCase):
    def test_it_is_the_constant_the_crate_declares(self):
        source = build._HARDWARE_FORMAT_SOURCE.read_text(encoding='utf-8')
        declared = re.findall(r'^pub const VERSION: u32 = (\d+);', source, re.MULTILINE)
        self.assertEqual(len(declared), 1, 'one declaration, so one answer')
        self.assertEqual(build._hardware_format_version(), int(declared[0]))

    def test_it_is_read_and_not_assumed(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'format.rs'
            source.write_text(
                '/// The format version.\n'
                'pub const VERSION: u32 = 7;\n'
                'pub const MAX_I2C_BUSES: usize = 2;\n',
                encoding='utf-8',
            )
            self.assertEqual(build._hardware_format_version(source), 7)

    def test_a_source_without_the_constant_stops_the_publish(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'format.rs'
            # The same name with another type, and the constant in a comment:
            # neither is the declaration.
            source.write_text(
                'pub const VERSION: &str = "1";\n'
                '// pub const VERSION: u32 = 1;\n',
                encoding='utf-8',
            )
            with self.assertRaises(SystemExit):
                build._hardware_format_version(source)


class AppLinksHardwareDescriptions(unittest.TestCase):
    def _lockfile(self, directory: str, packages: list[str]) -> Path:
        lockfile = Path(directory) / 'Cargo.lock'
        lockfile.write_text(
            'version = 4\n\n' + ''.join(
                f'[[package]]\nname = "{name}"\nversion = "0.1.0"\n\n'
                for name in packages
            ),
            encoding='utf-8',
        )
        return lockfile

    def test_an_image_that_links_the_crate_can_be_published(self):
        with tempfile.TemporaryDirectory() as directory:
            lockfile = self._lockfile(
                directory, ['scoreboard-config', 'scoreboard-hardware', 'scoreboard-ota'])
            self.assertTrue(build._app_links_hardware_descriptions(lockfile))

    def test_an_image_that_does_not_link_it_cannot(self):
        with tempfile.TemporaryDirectory() as directory:
            # A longer name that contains it is a different package.
            lockfile = self._lockfile(
                directory, ['scoreboard-config', 'scoreboard-hardware-tools', 'scoreboard-ota'])
            self.assertFalse(build._app_links_hardware_descriptions(lockfile))


class Sidecar(unittest.TestCase):
    SIGNATURE = 'ab12cd34ef567890' * 8

    def test_it_holds_the_version_the_signature_and_the_hardware_format(self):
        text = build.fw_sidecar('2026.12.22-a1b2c3d', self.SIGNATURE, 1)
        self.assertEqual(json.loads(text), {
            'version': '2026.12.22-a1b2c3d',
            'signature': self.SIGNATURE,
            'hardware': 1,
        })

    def test_the_hardware_format_is_a_number_as_the_backend_reads_it(self):
        text = build.fw_sidecar('v', self.SIGNATURE, 2)
        self.assertIn('"hardware": 2', text)
        self.assertNotIn('"hardware": "2"', text)

    def test_it_is_written_as_the_backends_test_expects_byte_for_byte(self):
        # `a_sidecar_as_publish_fw_writes_it_loads` in the backend holds this
        # same text. If one changes, change the other.
        self.assertEqual(
            build.fw_sidecar('2026.12.22-a1b2c3d', self.SIGNATURE, 1),
            '{\n'
            '  "version": "2026.12.22-a1b2c3d",\n'
            f'  "signature": "{self.SIGNATURE}",\n'
            '  "hardware": 1\n'
            '}\n',
        )


class PublishedBuildEnv(unittest.TestCase):
    CARGO_CONFIG = build.firmware_rs_directory / 'app' / '.cargo' / 'config.toml'

    def test_a_published_image_carries_its_version_and_the_small_debug_buffer(self):
        self.assertEqual(build.published_build_env('2026.12.22-a1b2c3d'), {
            'SCOREBOARD_FW_VERSION': '2026.12.22-a1b2c3d',
            'DEFMT_RTT_BUFFER_SIZE': '1024',
        })

    def test_the_build_is_run_with_it(self):
        failed = subprocess.CompletedProcess([], 1)
        with mock.patch.object(build.subprocess, 'run', return_value=failed) as run:
            with self.assertRaises(SystemExit):
                build.build_firmware_image('v')
        env = run.call_args.kwargs['env']
        self.assertLessEqual(build.published_build_env('v').items(), env.items())

    def test_a_bench_build_keeps_the_large_one_and_does_not_force_it(self):
        # A plain string is what gives way to the environment. A table with
        # `force = true` would win over it, and put 4 KB in every unit.
        config = tomllib.loads(self.CARGO_CONFIG.read_text(encoding='utf-8'))
        self.assertEqual(config['env']['DEFMT_RTT_BUFFER_SIZE'], '4096')


def _vector_table(reset: int, length: int, fill: int) -> bytes:
    """Stand-in firmware: a stack pointer, a reset vector, and `fill` after."""
    return struct.pack('<II', 0x2008_0000, reset).ljust(length, bytes([fill]))


def _unpack(file: bytes) -> list[dict]:
    """A UF2 file as its blocks, every field read out."""
    blocks = []
    for offset in range(0, len(file), 512):
        block = file[offset:offset + 512]
        (start0, start1, flags, address, size, number, count,
         family) = struct.unpack('<8I', block[:32])
        blocks.append({
            'magics': (start0, start1, struct.unpack('<I', block[508:])[0]),
            'flags': flags, 'address': address, 'size': size, 'number': number,
            'count': count, 'family': family,
            'payload': block[32:32 + size], 'rest': block[32 + size:508],
        })
    return blocks


def _flash(file: bytes, base: int) -> bytes:
    """What the file leaves in flash from `base`, read back out of its blocks."""
    flash = bytearray()
    for block in _unpack(file):
        assert block['address'] == base + len(flash), 'one contiguous run'
        flash += block['payload']
    return bytes(flash)


class Uf2(unittest.TestCase):
    def test_every_block_is_one_the_rp2350_boot_rom_takes(self):
        data = bytes(range(256)) * 3 + b'tail'
        file = build.uf2(data, 0x1000_0000)
        self.assertEqual(len(file) % 512, 0)
        blocks = _unpack(file)
        self.assertEqual(len(blocks), 4)
        for number, block in enumerate(blocks):
            self.assertEqual(block['magics'], (0x0A324655, 0x9E5D5157, 0x0AB16F30))
            self.assertEqual(block['flags'], 0x2000, 'a family ID follows the count')
            self.assertEqual(block['family'], 0xE48BFF59, 'rp2350-arm-s')
            self.assertEqual(block['size'], 256, 'one flash page')
            self.assertEqual(block['number'], number)
            self.assertEqual(block['count'], len(blocks))
            self.assertEqual(block['address'], 0x1000_0000 + 256 * number)
            self.assertEqual(block['rest'], bytes(476 - 256), 'zero past the payload')

    def test_the_last_page_is_filled_out_with_erased_flash(self):
        data = b'\x00' * 300
        flash = _flash(build.uf2(data, 0x1000_0000), 0x1000_0000)
        self.assertEqual(flash, data + b'\xff' * (512 - 300))

    def test_data_that_ends_on_a_page_gets_no_page_after_it(self):
        self.assertEqual(len(_unpack(build.uf2(b'\x00' * 512, 0x1000_0000))), 2)

    def test_an_address_off_a_page_boundary_is_refused(self):
        with self.assertRaises(SystemExit):
            build.uf2(b'\x00' * 256, 0x1000_0080)


class UsbImage(unittest.TestCase):
    """The layout is the real one, read from firmware-rs/layout as the
    command reads it; the bootloader and the image are stand-ins."""

    def setUp(self):
        self.layout = build._layout_consts()
        self.base = self.layout['FLASH_BASE']
        self.active = self.layout['ACTIVE_OFFSET']
        self.bootloader = _vector_table(self.base + 0x1CD, 14_208, 0xB0)
        self.image = _vector_table(self.base + self.active + 0x1CD, 70_001, 0xA5)

    def flash(self) -> bytes:
        return _flash(build.usb_image(self.bootloader, self.image, self.layout), self.base)

    def test_the_layout_is_the_one_the_proven_file_had(self):
        # 2026-12-21: bootloader at 0, 0xFF up to 0xA000, the image at 0xA000.
        self.assertEqual(self.base, 0x1000_0000)
        self.assertEqual(self.layout['BOOT_OFFSET'], 0)
        self.assertEqual(self.layout['STATE_OFFSET'], 0x8000)
        self.assertEqual(self.layout['STATE_SIZE'], 0x2000)
        self.assertEqual(self.active, 0xA000)

    def test_the_bootloader_is_at_flash_offset_zero(self):
        self.assertEqual(self.flash()[:len(self.bootloader)], self.bootloader)

    def test_the_image_is_at_the_active_partition_byte_for_byte(self):
        flash = self.flash()
        self.assertEqual(flash[self.active:self.active + len(self.image)], self.image)

    def test_everything_between_them_is_erased_and_that_blanks_the_state_partition(self):
        flash = self.flash()
        between = flash[len(self.bootloader):self.active]
        self.assertEqual(between, b'\xff' * len(between))
        state = self.layout['STATE_OFFSET']
        self.assertEqual(
            flash[state:state + self.layout['STATE_SIZE']],
            b'\xff' * self.layout['STATE_SIZE'],
        )

    def test_it_ends_at_the_end_of_the_images_last_page(self):
        flash = self.flash()
        end = self.active + len(self.image)
        self.assertEqual(len(flash), end + (-end % 256))
        self.assertEqual(flash[end:], b'\xff' * (len(flash) - end))
        # Nothing is written anywhere near the storage region, where the
        # board's configuration is.
        self.assertLess(len(flash), self.layout['STORAGE_OFFSET'])

    def test_it_is_one_file_of_whole_blocks_from_the_start_of_flash(self):
        file = build.usb_image(self.bootloader, self.image, self.layout)
        blocks = _unpack(file)
        self.assertEqual(blocks[0]['address'], self.base)
        self.assertEqual({block['count'] for block in blocks}, {len(blocks)})
        self.assertEqual({block['family'] for block in blocks}, {0xE48BFF59})

    def test_a_bootloader_that_fills_its_partition_fits_and_one_byte_more_does_not(self):
        size = self.layout['BOOT_SIZE']
        full = _vector_table(self.base + 0x1CD, size, 0xB0)
        flash = _flash(build.usb_image(full, self.image, self.layout), self.base)
        self.assertEqual(flash[:size], full)
        with self.assertRaises(SystemExit):
            build.usb_image(full + b'\xb0', self.image, self.layout)

    def test_an_image_larger_than_the_active_partition_is_refused(self):
        too_large = _vector_table(
            self.base + self.active + 0x1CD, self.layout['ACTIVE_SIZE'] + 1, 0xA5)
        with self.assertRaises(SystemExit):
            build.usb_image(self.bootloader, too_large, self.layout)

    def test_an_image_linked_for_flash_offset_zero_is_refused(self):
        # A standalone build: the same ELF path as the published one, and the
        # mistake DRILL.md warns about.
        standalone = _vector_table(self.base + 0x1CD, 70_001, 0xA5)
        with self.assertRaises(SystemExit):
            build.usb_image(self.bootloader, standalone, self.layout)

    def test_an_image_in_the_bootloaders_place_is_refused(self):
        # Small enough to fit the bootloader's partition, and linked for the
        # active one: the boot ROM would jump into it at the wrong address.
        not_the_bootloader = _vector_table(self.base + self.active + 0x1CD, 14_208, 0xA5)
        with self.assertRaises(SystemExit):
            build.usb_image(not_the_bootloader, self.image, self.layout)

    def test_a_layout_whose_state_partition_would_not_be_blanked_is_refused(self):
        moved = dict(self.layout, STATE_OFFSET=self.active + self.layout['ACTIVE_SIZE'])
        with self.assertRaises(SystemExit):
            build.usb_image(self.bootloader, self.image, moved)


if __name__ == '__main__':
    unittest.main()
