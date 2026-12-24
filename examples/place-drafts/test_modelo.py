import json
import os
import subprocess
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

CLIENTE = """#!/usr/bin/env python3
import json, sys
from pathlib import Path
Path(__file__).with_name('visto').write_text(json.dumps([sys.argv[1:], sys.stdin.read()]))
m = dict(role='assistant', stopReason='stop', content=[dict(type='text', text='bien')])
print(json.dumps(dict(type='agent_end', messages=[m]), separators=(',', ':')))
"""


class Modelo(unittest.TestCase):
    def test_llamada_aislada(self):
        with TemporaryDirectory() as t:
            pi = Path(t) / "pi"
            pi.write_text(CLIENTE)
            pi.chmod(0o700)
            entorno = {k: v for k, v in os.environ.items() if k != "FICHAS_PI"} | {
                "HOME": t,
                "PATH": t + os.pathsep + os.environ["PATH"],
                "FICHAS_MODELO": "synthetic",
                "FICHAS_REGISTRO": t + "/uso",
            }
            subprocess.run(
                [
                    sys.executable,
                    "-c",
                    "import modelo; modelo.llama('s', 'página', 'high', 'x')",
                ],
                cwd=Path(__file__).parent,
                env=entorno,
                check=True,
                timeout=30,
            )
            args, entrada = json.loads((Path(t) / "visto").read_text())
        self.assertEqual(entrada, "página")
        for opcion in [
            "tools",
            "extensions",
            "mcp",
            "skills",
            "prompt-templates",
            "context-files",
            "themes",
            "approve",
            "session",
        ]:
            self.assertIn("--no-" + opcion, args)
        self.assertEqual(args[args.index("--thinking") + 1], "high")
