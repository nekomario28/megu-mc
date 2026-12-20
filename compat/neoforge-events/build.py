#!/usr/bin/env python3
"""Build a bounded adapter against actual pinned NeoForge game-bus/event APIs."""
import argparse, hashlib, json, os, pathlib, shutil, subprocess, sys, urllib.request
ROOT=pathlib.Path(__file__).resolve().parent
sys.path.insert(0,str(ROOT.parent/'fabric-probe'))
from build import sha, jar

def main():
    p=argparse.ArgumentParser()
    p.add_argument('--java-home',required=True)
    p.add_argument('--with-generated',action='store_true',help='also generate and compile local pure Vanilla/NeoForge shims into .build/')
    p.add_argument('--vanilla-jar',type=pathlib.Path,default=None)
    p.add_argument('--mappings',type=pathlib.Path,default=None)
    args=p.parse_args()
    cache=ROOT/'.cache';cache.mkdir(exist_ok=True)
    build=ROOT/'.build'
    if build.exists():shutil.rmtree(build)
    build.mkdir();paths={}
    pins=json.loads((ROOT/'dependencies.json').read_text())
    for name,pin in pins.items():
        path=cache/pin['url'].rsplit('/',1)[1]
        if not path.exists():
            with urllib.request.urlopen(pin['url'],timeout=30) as response:data=response.read(20*1024*1024+1)
            if len(data)>20*1024*1024 or hashlib.sha256(data).hexdigest()!=pin['sha256']:raise RuntimeError('Pinned download mismatch: '+name)
            path.write_bytes(data)
        if sha(path)!=pin['sha256']:raise RuntimeError('Pinned hash mismatch: '+name)
        paths[name]=path
    libraries=[path for name,path in paths.items() if name!='mod' and not name.endswith('_sources')]
    handwritten_root=ROOT/'java'
    handwritten=sorted(handwritten_root.rglob('*.java'))
    handwritten_rels={str(path.relative_to(handwritten_root)) for path in handwritten}
    sources=list(handwritten)+[ROOT.parent/'fabric-probe/java/net/megu/probe/Host.java']
    surface_file=ROOT/'shim-surface.json'
    generated_receipt={}
    if args.with_generated:
        tools_dir=ROOT.parents[1]/'tools'
        gen_surface=build/'generated'/'shim-surface.json'
        gen_src=build/'generated-src'
        gen_cmd=[sys.executable,str(tools_dir/'gen_shim_surface.py'),'--mode','full','--out',str(gen_surface)]
        if args.vanilla_jar is not None:gen_cmd+=['--vanilla-jar',str(args.vanilla_jar)]
        if args.mappings is not None:gen_cmd+=['--mappings',str(args.mappings)]
        subprocess.run(gen_cmd,check=True)
        subprocess.run([sys.executable,str(tools_dir/'gen_neoforge_shims.py'),'--surface',str(gen_surface),'--out-dir',str(gen_src)],check=True)
        gen_files=[path for path in sorted(gen_src.rglob('*.java')) if str(path.relative_to(gen_src)) not in handwritten_rels]
        sources+=gen_files
        surface_file=gen_surface
        generated_receipt={'generated_surface_sha256':sha(gen_surface),'generated_java_count':len(gen_files)}
    classes=build/'classes';classes.mkdir()
    subprocess.run([str(pathlib.Path(args.java_home)/'bin/javac'),'-J-Xmx128m','--release','21','-proc:none','-cp',os.pathsep.join(map(str,libraries)),'-d',str(classes),*map(str,sources)],check=True)
    contents={str(path.relative_to(classes)):path.read_bytes() for path in classes.rglob('*.class')}
    contents['net/megu/neoforge/shim-surface.json']=surface_file.read_bytes()
    jar(build/'game.jar',contents)
    (build/'classpath.txt').write_text(os.pathsep.join(map(str,[build/'game.jar',*libraries])))
    receipt={'pins':pins,'sources':{str(path):sha(path) for path in sources},'surface_sha256':sha(surface_file),'jar_sha256':sha(build/'game.jar')}
    receipt.update(generated_receipt)
    (build/'build-receipt.json').write_text(json.dumps(receipt,indent=2)+'\n')
    print(build/'classpath.txt')
if __name__=='__main__':main()
