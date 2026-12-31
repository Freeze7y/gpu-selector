import unittest
from app_preferences import preference_string, preference_state, adapter_options

class SpecificGPU(unittest.TestCase):
    def test_roundtrip(self):
        did = '10DE&2C05&89F61043'
        raw = preference_string('AutoHDREnable=1;GpuPreference=2;', did)
        self.assertEqual(raw, 'AutoHDREnable=1;SpecificAdapter='+did+';GpuPreference=1073741824;')
        self.assertEqual(preference_state(raw)[0], did)
        self.assertEqual(preference_string(raw, 0), 'AutoHDREnable=1;')
        self.assertIsNone(preference_state(raw+'GpuPreference=2;')[0])

    def test_ambiguous(self):
        g = dict(name='GPU', did='1002&73EF&00001EFE')
        self.assertEqual(adapter_options([g]), {'1002&73EF&1EFE':'GPU'})
        self.assertFalse(adapter_options([g,g]))
        self.assertFalse(adapter_options([dict(g,present=False)]))
        with self.assertRaises(ValueError):
            preference_string(None, g['did']+';Other=1')
