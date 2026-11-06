p='vscode/extension.js'
s=open(p,encoding='utf-8').read()
s=s.replace("const { spawn } = require('child_process');", "const { spawn, exec } = require('child_process');")
open(p,'w',encoding='utf-8').write(s)
print('done')
PY