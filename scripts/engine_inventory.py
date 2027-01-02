"""Build Speech's model inventory from native engine data, never edit upstream."""
import argparse
import hashlib
import functools
import concurrent.futures
import json
import os
import re
import subprocess
import tempfile
import sys
import urllib.parse
import urllib.request
from pathlib import Path, PurePosixPath


def safe(name):
    if not name or any(p in ('', '.', '..') or '\\' in p or ':' in p for p in name.split('/')):
        raise ValueError(name)
    return name


def specs(root, revision=None):
    if not revision:
        for path in sorted((root / 'model_specs').glob('*.json')):
            yield json.loads(path.read_text('utf8'))
        return
    if not re.fullmatch('[a-f0-9]{8,40}', revision):
        raise ValueError('expected audio.cpp commit')
    def git(*args, **kwargs):
        return subprocess.check_output(['git', '-C', str(root), *args], **kwargs)
    paths = git('ls-tree', '-r', '--name-only', revision, 'model_specs').decode().splitlines()
    refs = ''.join(f'{revision}:{path}\n' for path in paths if path.endswith('.json'))
    data = git('cat-file', '--batch', input=refs.encode())
    offset = 0
    while offset < len(data):
        start = data.index(b'\n', offset) + 1
        size = int(data[offset:start].split()[-1])
        yield json.loads(data[start:start+size])
        offset = start + size + 1


def audio(root, revision=None):
    for spec in specs(root, revision):
        for pkg in spec['packages']:
            source = pkg.get('download', spec.get('package_defaults', {}).get('download', {}))
            if source.get('kind') != 'huggingface_snapshot' or spec['family'] == 'stable_audio':
                continue
            prefix = PurePosixPath(pkg.get('strip_prefix') or '.')
            files = {safe(f): safe(str(PurePosixPath(f).relative_to(prefix))) for f in pkg['files']}
            if pkg['id'] == 'chatterbox_turbo_f16' and source['repo'] == 'audio-cpp/audio.cpp-gguf':
                # Self-contained audio.cpp repack, not the incompatible two-file llama.cpp export.
                source = {'repo': 'delebash/chatterbox-turbo-GGUF'}
                files = {'chatterbox-turbo-f16.gguf': 'chatterbox-turbo-f16.gguf'}
            yield dict(engine='audio.cpp', family=spec['family'], title=spec['display_name'],
                       description=spec['description'], category=spec['category'], languages=spec['languages'], name=pkg['display_name'],
                       variant=pkg['id'], precision=pkg['precision'], format=pkg['format'],
                       directory=safe(pkg['target_directory']), repo=source['repo'],
                       ref=source.get('revision') or 'main', files=files,
                       **({'gated': True} if source.get('gated') else {}))


def community_drama():
    # The HF publishers explicitly target the audio.cpp fish_drama3 backend.
    for suffix, repo, filename, label in [
        ('fp32_router', 'Jmica/Drama-3-GGUF', 'drama-3-backbone-8bit-F32-routers-experts-Q4_K_S.gguf', 'Q4_K_S · Q8_0 · FP32 Router'),
        ('fp32_router_bf16', 'Jmica/Drama-3-GGUF', 'drama-3-backbone-8bit-F32-routers-BF16-embed-head-experts-Q4_K_S.gguf', 'Q4_K_S · Q8_0 · FP32 Router · BF16 Embed/Head'),
        ('light_vulkan', 'RubiTeVe/Drama-3-GGUF-audiocpp-Vulkan', 'drama-3-light-Q4_K_S.gguf', 'Light Q4_K_S · Vulkan'),
    ]:
        yield dict(engine='audio.cpp', family='fish_drama3', title='Fish Audio Drama 3',
                   category='tts', languages=['auto'], name='Drama 3 '+label,
                   variant='fish_drama3_'+suffix, precision='q4_k_s', format='gguf',
                   directory='Drama-3-GGUF', repo=repo, ref='main', files={filename:filename})


def drama():
    for precision, repo in [('q4', 'apiplant/drama-q4'), ('fp8', 'fishaudio/drama-3')]:
        yield dict(engine='drama-rs', family='fish_drama3', title='Fish Audio Drama 3',
                   category='tts', name='Drama 3 '+precision.upper(), variant='drama_'+precision,
                   precision=precision, format='safetensors', directory='drama-3' if precision=='fp8' else 'drama-3-q4',
                   repo=repo, ref='main', files={}, requires=['drama_q4'] if precision == 'fp8' else [])


class HubRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, *args):
        redirected = super().redirect_request(req, *args)
        if redirected is not None:
            redirected.remove_header('Authorization')
        return redirected


def hub_open(url):
    request = urllib.request.Request(url)
    if os.environ.get('HF_TOKEN') and url.startswith('https://huggingface.co/'):
        request.add_unredirected_header('Authorization', 'Bearer ' + os.environ['HF_TOKEN'])
    return urllib.request.build_opener(HubRedirect()).open(request, timeout=25)


def metadata(key):
    repo, ref = key
    if not re.fullmatch(r'[\w.-]+/[\w.-]+', safe(repo)):
        raise ValueError(repo)
    url = 'https://huggingface.co/api/models/'+repo+'/revision/'+urllib.parse.quote(ref, safe='')+'?blobs=true'
    try:
        with hub_open(url) as response:
            data = json.loads(response.read(4_000_000))
        if not re.fullmatch('[a-f0-9]{40}', data['sha']):
            raise ValueError(repo)
        return data['sha'], {i['rfilename']: i for i in data['siblings']}
    except (OSError, ValueError, KeyError) as error:
        print(repo, error, file=sys.stderr)
        return None


@functools.cache
def auxiliary(repo, revision, name, size, blob_id):
    if size > 12_000_000 or not name.lower().endswith(('.json','.jinja','.yaml','.txt','.md','license','notice','.tiktoken','.model','sha256sums')):
        raise ValueError('missing SHA-256 for '+name)
    from hf_asset import download
    with tempfile.TemporaryDirectory() as folder:
        path = download(repo, revision, safe(name), folder)
        with open(path, 'rb') as response:
            data = response.read(size+1)
    if len(data) != size or hashlib.sha1(b'blob %d\0'%size+data).hexdigest() != blob_id:
        raise ValueError('incorrect metadata '+name)
    return hashlib.sha256(data).hexdigest()


def resolve(item, info):
    revision, entries = info
    files = item['files']
    if item['engine'] == 'drama-rs':
        if item['precision'] == 'fp8':
            files = {f:f for f in entries if re.fullmatch(r'model[-\dof]*\.safetensors', f)}
            if not files:
                raise ValueError('no FP8 shards')
            files['config.json'] = 'config.json'
            files['model.safetensors.index.json'] = 'model.safetensors.index.json'
        else:
            files = {f:f for f in entries if f.endswith(('.safetensors','.json'))}
            if not {'tower.safetensors','codec.safetensors','globals.safetensors','tokenizer.json'} <= files.keys():
                raise ValueError('incomplete Q4')
    if not files or len(set(files.values())) != len(files):
        raise ValueError('empty or duplicate path')
    payload = []
    for name, target in files.items():
        blob = entries[name]
        digest = blob.get('lfs', {}).get('sha256')
        if not digest:
            digest = auxiliary(item['repo'],revision,name,blob['size'],blob['blobId'])
        if not re.fullmatch('[a-f0-9]{64}',digest) or blob['size'] <= 0:
            raise ValueError('invalid file')
        payload.append(dict(path=safe(target), remote=safe(name), bytes=blob['size'], sha256=digest))
    return {k:v for k,v in item.items() if k != 'ref'} | dict(revision=revision, files=payload)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('audio', type=Path)
    parser.add_argument('--revision', help='Pinned audio.cpp commit; no checkout required')
    args = parser.parse_args()
    rows = [*audio(args.audio, args.revision), *drama(), *community_drama()]
    key = lambda row: (row['repo'],row['ref'])
    sources = sorted(set(map(key, rows)))
    with concurrent.futures.ThreadPoolExecutor(6) as pool:
        index = dict(zip(sources,pool.map(metadata,sources)))
        def check(row):
            try:
                if index[key(row)]:
                    return resolve(row,index[key(row)])
            except (KeyError,ValueError,OSError) as error:
                print(row['variant'],error,file=sys.stderr)
        result = list(filter(None,pool.map(check,rows)))
    if not result or len({r['variant'] for r in result}) != len(result):
        raise ValueError('empty inventory or duplicate variants')
    print(len(result),'verified manifests of',len(rows),file=sys.stderr)
    json.dump(result,sys.stdout,ensure_ascii=False,indent=1)


if __name__ == '__main__':
    main()
