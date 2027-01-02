import struct
import unittest
from pathlib import Path
from xml.etree import ElementTree

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / 'assets'


class BrandAssetsTest(unittest.TestCase):
    def test_required_vector_assets_are_valid(self):
        for name in ('logo.svg', 'icon.svg', 'icon-dark.svg', 'icon-light.svg', 'icon-mono.svg', 'favicon.svg'):
            with self.subTest(name=name):
                root = ElementTree.parse(ASSETS / name).getroot()
                self.assertTrue(root.tag.endswith('svg'))
                self.assertIn('viewBox', root.attrib)

    def test_png_dimensions(self):
        for name, expected in (('logo.png', (1024, 1024)), ('social-preview.png', (1280, 640))):
            with self.subTest(name=name):
                data = (ASSETS / name).read_bytes()
                self.assertEqual(data[:8], b'\x89PNG\r\n\x1a\n')
                self.assertEqual(struct.unpack('>II', data[16:24]), expected)

    def test_brand_guide_exists(self):
        self.assertTrue((ASSETS / 'BRAND.md').is_file())


if __name__ == '__main__':
    unittest.main()
