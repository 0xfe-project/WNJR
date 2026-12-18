import pathlib,sys,subprocess,shutil
P=pathlib.Path
here=P(__file__).resolve().parent
for name,root in [('base',P(sys.argv[1]).resolve()),('new',here.parents[1])]:
 d=P(name);d.mkdir(exist_ok=True)
 shutil.copy(here/'probe.rs',d/'main.rs')
 shutil.copy(root/'Cargo.lock',d/'Cargo.lock')
 manifest='''[workspace]
[package]
name="probe"
version="0.1.0"
edition="2021"
[[bin]]
name="probe"
path="main.rs"
[features]
levels=[]
[dependencies]
wat="1.246.2"
'''
 for dep in ['wnjr-core','njvm','njvm-ir','codegen-core']:
  manifest+=f'{dep}={{path="{root/dep}"}}\n'
 manifest+=f'tracked_alloc={{package="njvm-tracked-alloc",path="{root}/tools/tracked-alloc"}}\n'
 (d/'Cargo.toml').write_text(manifest)
 subprocess.run(['cargo','build','--release','--offline','--target-dir','../out']+(['--features','levels'] if name=='new' else []),cwd=d,check=True)
 shutil.copy('out/release/probe',name+'.exe')
