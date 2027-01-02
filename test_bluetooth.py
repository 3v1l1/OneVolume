"""No host audio or Bluetooth calls."""
import json
import subprocess
import unittest
from unittest.mock import Mock, call, patch
import onevolume as ov

ADDRESS = '00:11:22:33:44:55'
NAME = 'bluez_output.00_11_22_33_44_55.1'


class Recovery(unittest.TestCase):
    def setUp(self):
        def mock(obj, field):
            p = patch.object(obj, field)
            self.addCleanup(p.stop)
            return p.start()
        self.read = mock(ov.subprocess, 'check_output')
        self.run = mock(ov.subprocess, 'run')
        mock(ov.time, 'sleep')
        self.output = NAME
        self.channels = 1
        self.device_info = 'UUID: Audio Sink (0000110b-0000-1000-8000-00805f9b34fb)'
        self.captures = b''
        self.graph = [{'type':'PipeWire:Interface:Core','info':{'cookie':7}}]
        def fake(args, **kwargs):
            if args[0] == 'bluetoothctl':
                self.assertEqual(args, ['bluetoothctl','info',ADDRESS])
                return self.device_info
            if args[0] == 'pw-dump':
                return json.dumps(self.graph)
            if args[-1] == 'source-outputs':
                return self.captures
            if args[-1] == 'get-default-sink':
                return self.output
            if args[-1] == 'sinks':
                return f'13 {self.output} PipeWire s16le {self.channels}ch 16000Hz SUSPENDED'
            self.fail(args)
        self.read.side_effect = fake
        self.cancel = Mock()
        self.cancel.wait.return_value = self.cancel.is_set.return_value = False

    def attempt(self):
        ov.recover_bluetooth(ADDRESS, 7, self.cancel)

    def test_idle_mono(self):
        self.attempt()
        self.assertEqual([c.args[0] for c in self.run.call_args_list],
                         [['bluetoothctl','disconnect',ADDRESS],
                          ['bluetoothctl','connect',ADDRESS,'a2dp-sink']])
        self.assertEqual(self.cancel.wait.call_args_list, [call(15),call(1)])

    def test_launch_identity(self):
        with patch.object(ov.shutil,'which',return_value='found'):
            self.assertIsNone(ov.stereo_address())
            self.channels = 2
            self.assertEqual(ov.stereo_address(), ADDRESS)
            self.output = NAME[:-1]+'43'
            self.assertEqual(ov.stereo_address(), ADDRESS)

    def test_other_default(self):
        for self.output in ['alsa_output.x', NAME.replace('00_', 'FF_'), NAME+'-extra']:
            self.attempt()
        self.run.assert_not_called()

    def test_stereo(self):
        self.channels = 2
        self.attempt()
        self.run.assert_not_called()

    def test_capture(self):
        self.captures = b'77'
        self.attempt()
        self.run.assert_not_called()

    def test_graph_activity(self):
        for kind,state,role in [('Input','idle','Music'),('Input','running','Music'),
                                ('Output','running','Music'),('Output','idle','Phone')]:
            self.graph[1:] = [{'info':{'state':state,'props':{
                'media.class':f'Stream/{kind}/Audio','media.role':role}}}]
            self.attempt()
        self.run.assert_not_called()

    def test_cookie_change(self):
        self.graph[0]['info']['cookie'] = 8
        self.attempt()
        self.run.assert_not_called()

    def test_recheck(self):
        with patch.object(ov,'idle_mono',side_effect=[True,False]):
            self.attempt()
        self.run.assert_not_called()

    def test_cancel(self):
        self.cancel.is_set.return_value = True
        self.attempt()
        self.run.assert_not_called()

    def test_unavailable(self):
        self.read.side_effect = subprocess.TimeoutExpired('pactl',3)
        self.attempt()
        self.run.assert_not_called()

    def test_disconnect_timeout(self):
        self.run.side_effect = [subprocess.TimeoutExpired('bluetoothctl',20),None]
        self.attempt()
        self.assertEqual(self.run.call_count,2)
        self.assertEqual(self.run.call_args.args[0][1],'connect')

    def test_startup_only_once(self):
        with patch.object(ov,'guard'), patch.object(ov,'preflight',return_value=self.graph), \
             patch.object(ov.shutil,'which',return_value='found'), \
             patch.object(ov,'session',side_effect=[True,False]) as session:
            ov.run(restore=True)
            self.assertEqual(session.call_args_list,
                [call(False,7,reconnect=ADDRESS,startup=True),call(False,7)])
            self.channels = 2
            self.assertIsNone(ov.startup_address())

    def test_startup_idle_speaker(self):
        ov.recover_bluetooth(ADDRESS,7,self.cancel,startup=True)
        self.assertEqual([c.args[0][1] for c in self.run.call_args_list],['disconnect','connect'])

    def test_startup_skips_capture_or_changed_default(self):
        self.captures = b'12'
        ov.recover_bluetooth(ADDRESS,7,self.cancel,startup=True)
        self.captures = b''
        self.output = NAME.replace('00_', 'FF_')
        ov.recover_bluetooth(ADDRESS,7,self.cancel,startup=True)
        self.run.assert_not_called()

    def test_startup_requires_audio_sink_support(self):
        self.device_info = 'Headset only'
        ov.recover_bluetooth(ADDRESS,7,self.cancel,startup=True)
        self.run.assert_not_called()

    def test_opt_in(self):
        for opt in (False,True):
            with patch.object(ov,'guard'),patch.object(ov,'preflight',return_value=self.graph), \
                 patch.object(ov,'stereo_address',return_value=ADDRESS) as read, \
                 patch.object(ov,'session',side_effect=[True,False]) as session:
                ov.run(True,opt)
                self.assertEqual(session.call_args_list,
                    [call(True,7),call(True,7,reconnect=ADDRESS) if opt else call(True,7)])
                if not opt:read.assert_not_called()


if __name__ == '__main__':
    unittest.main()
