#!/usr/bin/env python3
"""Extrai do .als (gzip XML) a especificação dos 3 efeitos: X-Pad, Noise, Revolo.
Uso: python3 extract_spec.py "RMX ABLETON 5.0.als" assets/rmx_spec.json"""
import gzip, json, sys, xml.etree.ElementTree as ET

src, dst = sys.argv[1], sys.argv[2]
root = ET.fromstring(gzip.open(src).read())
def v(e, p):
    x = e.find(p); return None if x is None else x.get('Value')
def f(e, p):
    x = v(e, p); return None if x is None else float(x)
tracks = {v(t, 'Name/EffectiveName'): t for t in root.find('LiveSet/Tracks')}

def keymidi(param):
    km = param.find('KeyMidi')
    if km is None: return None
    ch = int(v(km, 'Channel'))
    d = {'is_note': v(km, 'IsNote') == 'true', 'channel': ch + 1 if ch < 16 else None,
         'number': int(v(km, 'NoteOrController')), 'macro_mapped': ch == 16,
         'range': [f(param, 'MidiControllerRange/Min'), f(param, 'MidiControllerRange/Max')]}
    return d

def sample_info(simpler):
    fr = simpler.find('.//SampleRef/FileRef/RelativePath')
    sr = simpler.find('.//SampleRef/DefaultSampleRate')
    part = simpler.find('.//MultiSamplePart')
    return {'file': fr.get('Value') if fr is not None else None,
            'sample_rate': int(sr.get('Value')) if sr is not None else None,
            'start': int(float(v(part, 'SampleStart'))), 'end': int(float(v(part, 'SampleEnd'))),
            'volume_db': f(simpler, 'VolumeAndPan/Volume/Manual'),
            'transpose': f(simpler, 'Pitch/TransposeKey/Manual'),
            'env_attack_ms': f(simpler, 'VolumeAndPan/Envelope/AttackTime/Manual'),
            'env_decay_ms': f(simpler, 'VolumeAndPan/Envelope/DecayTime/Manual'),
            'env_sustain': f(simpler, 'VolumeAndPan/Envelope/SustainLevel/Manual'),
            'env_release_ms': f(simpler, 'VolumeAndPan/Envelope/ReleaseTime/Manual'),
            'playback_mode': int(v(simpler, 'Globals/PlaybackMode'))}

spec = {'source': src.split('/')[-1], 'live_version': root.get('Creator'),
        'global_quantization_enum': int(v(root, 'LiveSet/GlobalQuantisation')), 'xpad': {}, 'noise': {}, 'revolo': {}}

# ---- X-Pad one-shots (PLAY MODE, Drum Rack) ----
pm = tracks['PLAY MODE']
dr = pm.find('DeviceChain/DeviceChain/Devices/DrumGroupDevice')
hits = []
for br in dr.findall('Branches/DrumBranch'):
    s = br.find('.//OriginalSimpler')
    note = 128 - int(v(br, 'BranchInfo/ReceivingNote'))  # Live guarda 128-nota
    info = sample_info(s); info.update({'note': note, 'choke_group': int(v(br, 'BranchInfo/ChokeGroup'))})
    info['name'] = info['file'].split('/')[-1].replace(' RMX 1000-1.wav', '').lower().replace(' ', '')
    hits.append(info)
spec['xpad']['hits'] = sorted(hits, key=lambda h: h['note'])
spec['xpad']['hits_track_volume'] = {'value': f(pm, 'DeviceChain/Mixer/Volume/Manual'), 'midi': keymidi(pm.find('DeviceChain/Mixer/Volume'))}

# ---- X-Pad roll (ROLL LOOPS) ----
rl = tracks['ROLL LOOPS']
top = rl.find('DeviceChain/DeviceChain/Devices')[0]
roll_instr = []
for br in top.findall('Branches/*'):
    sub = br.find('DeviceChain/MidiToAudioDeviceChain/Devices')[0]
    slices = []
    for sb in sub.findall('Branches/*'):
        s = sb.find('DeviceChain/MidiToAudioDeviceChain/Devices/OriginalSimpler')
        si = sample_info(s)
        si['selector'] = [int(v(sb, 'BranchSelectorRange/Min')), int(v(sb, 'BranchSelectorRange/Max'))]
        slices.append(si)
    m0 = sub.find('MacroControls.0')
    cs = sub.find('ChainSelector')
    roll_instr.append({'selector': int(v(br, 'BranchSelectorRange/Min')),
                       'rsmpl_macro_value': f(m0, 'Manual'),
                       'chain_selector_range': keymidi(cs)['range'] if keymidi(cs) else None,
                       'file': slices[0]['file'], 'slices': slices})
names = {0: 'snare', 1: 'kick', 2: 'hihat', 3: 'clap'}
for r in roll_instr: r['name'] = names[r['selector']]
spec['xpad']['roll_instruments'] = roll_instr
spec['xpad']['roll_pitch_macro'] = {'name': v(top, 'MacroDisplayNames.0'), 'value': f(top, 'MacroControls.0/Manual'), 'midi': keymidi(top.find('MacroControls.0'))}
spec['xpad']['roll_instrument_selector'] = {'value': f(top, 'ChainSelector/Manual'), 'midi': keymidi(top.find('ChainSelector'))}
spec['xpad']['roll_track_volume'] = {'value': f(rl, 'DeviceChain/Mixer/Volume/Manual'), 'midi': keymidi(rl.find('DeviceChain/Mixer/Volume'))}
clips = []
for cs in rl.findall('DeviceChain/MainSequencer/ClipSlotList/ClipSlot'):
    c = cs.find('.//MidiClip')
    if c is None: continue
    times = sorted(float(n.get('Time')) for n in c.iter('MidiNoteEvent'))
    midi = keymidi(cs)
    clips.append({'name': v(c, 'Name'), 'launch_mode': int(v(c, 'LaunchMode')), 'launch_quantization': int(v(c, 'LaunchQuantisation')),
                  'loop_beats': [f(c, 'Loop/LoopStart'), f(c, 'Loop/LoopEnd')], 'step_beats': times[1] - times[0] if len(times) > 1 else None,
                  'notes': len(times), 'note_key': int(c.find('.//KeyTrack/MidiKey').get('Value')), 'midi': midi})
spec['xpad']['roll_clips'] = clips

# ---- Noise / Revolo ----
def mapped_params(rack):
    out = []
    for p in rack.iter():
        km = p.find('KeyMidi') if len(p) else None
        if km is not None and v(km, 'Channel') == '16' and p is not rack:
            out.append(p)
    return out

def describe_track(t):
    devs = t.find('DeviceChain/DeviceChain/Devices')
    res = {'track_volume': f(t, 'DeviceChain/Mixer/Volume/Manual'), 'racks': [], 'devices_after_racks': []}
    for d in devs:
        if d.tag == 'AudioEffectGroupDevice':
            rack = {'macro_name': v(d, 'MacroDisplayNames.0'), 'midi': keymidi(d.find('MacroControls.0')), 'chain': [], 'mappings': []}
            for dev in d.find('Branches')[0].find('DeviceChain/AudioToAudioDeviceChain/Devices'):
                rack['chain'].append(dev.tag)
                for p in dev.iter():
                    km = p.find('KeyMidi')
                    if km is not None and v(km, 'Channel') == '16':
                        rack['mappings'].append({'device': dev.tag, 'param': p.tag, 'manual': f(p, 'Manual'), 'range': [f(p, 'MidiControllerRange/Min'), f(p, 'MidiControllerRange/Max')]})
                if dev.tag == 'AutoPan':
                    lfo = dev.find('Lfo')
                    rack['autopan'] = {c.tag: (c.find('Manual').get('Value') if c.find('Manual') is not None else c.get('Value')) for c in lfo if c.tag != 'LomId'}
                if dev.tag == 'Reverb':
                    rack['reverb'] = {k: f(dev, k + '/Manual') for k in ('DecayTime', 'PreDelay', 'RoomSize', 'MixDirect', 'MixDiffuse', 'MixReflect', 'ShelfHiFreq', 'ShelfHiGain')}
            res['racks'].append(rack)
        else:
            res['devices_after_racks'].append(d.tag)
    clip = None
    for cs in t.findall('DeviceChain/MainSequencer/ClipSlotList/ClipSlot'):
        c = cs.find('.//AudioClip')
        if c is not None:
            fr = c.find('.//SampleRef/FileRef/RelativePath')
            clip = {'name': v(c, 'Name'), 'file': fr.get('Value'), 'loop_beats': [f(c, 'Loop/LoopStart'), f(c, 'Loop/LoopEnd')],
                    'gain_linear': f(c, 'SampleVolume'),
                    'warp_markers': [(float(w.get('SecTime')), float(w.get('BeatTime'))) for w in c.iter('WarpMarker')]}
            break
    res['clip'] = clip
    return res

spec['noise'] = describe_track(tracks['NOISE FX'])
spec['revolo'] = describe_track(tracks['WHITE REVOLO'])
json.dump(spec, open(dst, 'w'), indent=1)
print('ok', dst)
