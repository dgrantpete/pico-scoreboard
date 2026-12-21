#!/usr/bin/env python3
"""What `publish-fw` writes beside a firmware image, without building one.

    python -m unittest discover -s tools -p "test_build.py"

Nothing here builds, signs, publishes or deploys, and nothing reads the
signing key. The sidecar is three values; these tests are about where the
third comes from and what `publish-fw` does when it is not there to be had.
The backend's half of the same contract is in
`backend/src/fw_update/handler.rs`, whose tests load a sidecar written exactly
as `fw_sidecar` writes it.
"""

import json
import re
import sys
import tempfile
import unittest
from pathlib import Path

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


if __name__ == '__main__':
    unittest.main()
