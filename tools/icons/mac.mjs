// 从项目自己的 PNG 构建输入组装 ICNS。普通应用构建无需 Chrome 和 npm 依赖。
import fs from 'node:fs';
import path from 'node:path';
import {execFileSync} from 'node:child_process';
import {tmpdir} from 'node:os';

const [app,target]=process.argv.slice(2);
const source=path.resolve('Resources','AppIcon.png');
function iconset(dir) {
  fs.mkdirSync(dir,{recursive:true});
  execFileSync('swift',[path.join(import.meta.dirname,'iconset.swift'),dir,source],{stdio:'inherit'});
}
if(app==='--iconset') iconset(target);
else {
  const tmp=fs.mkdtempSync(path.join(tmpdir(),'soul-icon-'));
  try {
    const set=path.join(tmp,'AppIcon.iconset');
    iconset(set);
    const name='AppIcon';
    const resources=path.join(app,'Contents','Resources');
    fs.mkdirSync(resources,{recursive:true});
    for (const file of ['StatusTemplate.png','StatusTemplate@2x.png']) {
      const input=path.resolve('Resources',file);
      if(fs.existsSync(input)) fs.copyFileSync(input,path.join(resources,file));
    }
    execFileSync('iconutil',['-c','icns',set,'-o',path.join(resources,name+'.icns')]);
    execFileSync('plutil',['-replace','CFBundleIconFile','-string',name,path.join(app,'Contents','Info.plist')]);
  } finally {fs.rmSync(tmp,{recursive:true,force:true});}
}
