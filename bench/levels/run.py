import csv, os, subprocess, statistics
from pathlib import Path

here = Path(__file__).resolve().parent
expected = sum(((i & 255)+7)**2 for i in range(1000000))
rows = {}
os.environ.pop('SF_NATIVE_DUMP_DIR', None)
for mode in 'JA':
    for level in ['baseline','0','1','2','3']:
        cmd = ['./base.exe' if level=='baseline' else './new.exe', mode, level]
        if mode == 'J':
            _, _, _, size, _ = map(int, subprocess.check_output(cmd).split())
            assert size > 0
        else:
            _, size, _ = map(int, subprocess.check_output(cmd).split())
            subprocess.run(['cc','-O2',here/'caller.c','-o','call'+level],check=True)
        rows[mode+level] = (cmd,size,[])
with open('samples.csv','w') as f:
    w=csv.writer(f,lineterminator='\n')
    w.writerow(['row','round','compile_ns','peak_KiB','bytes','runtime_ns','sum'])
    for i in range(12):
        keys=list(rows)
        for key in keys[i%10:]+keys[:i%10]:
            cmd,size,data=rows[key]
            result=list(map(int,subprocess.check_output(cmd).split()))
            rss=result.pop()
            if key.startswith('A'):
                ns,n=result
                assert size==n
                elapsed,total=map(int,subprocess.check_output(['./call'+key[1:]]).split())
            else:
                ns,elapsed,total,n=result
                assert n==size
            assert total==expected
            if i:
                data.append((ns/1000,rss,size,elapsed/1e6,1e9/elapsed))
                w.writerow([key,i,ns,rss,size,elapsed,total])
for k,(_,_,data) in rows.items():
    print(k,*[round(statistics.median(x),3) for x in zip(*data)])
