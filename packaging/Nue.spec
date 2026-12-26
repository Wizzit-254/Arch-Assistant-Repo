# -*- mode: python ; coding: utf-8 -*-
from PyInstaller.utils.hooks import collect_submodules
from PyInstaller.utils.hooks import collect_all

datas = []
binaries = []
hiddenimports = [
    'scipy.signal',
    'win32gui',
    'win32process',
    'win32con',
    'win32api',
    'win32clipboard',
    'win32cred',
    'win32pipe',
    'win32file',
    'pywintypes',
    'winerror',
    'comtypes',
    'httpx',
    'websocket',
    'nue_app.hotkeys',
    'nue_app.productivity',
    'nue_app.media_smtc',
    'nue_app.mcp_server',
    'nue_app.stt_parakeet',
    'nue_app.stt_moonshine',
    'onnx_asr',
]
hiddenimports += collect_submodules('nue_app')
hiddenimports += collect_submodules('nue_agent')
for pkg in (
    'onnx_asr',
    'kokoro_onnx',
    'espeakng_loader',
    'phonemizer',
    'sounddevice',
    '_sounddevice_data',
    'winrt',
):
    try:
        tmp_ret = collect_all(pkg)
        datas += tmp_ret[0]
        binaries += tmp_ret[1]
        hiddenimports += tmp_ret[2]
    except Exception:
        pass


a = Analysis(
    ['../src/nue_launcher.py'],
    pathex=['../src'],
    binaries=binaries,
    datas=datas,
    hiddenimports=hiddenimports,
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    excludes=[
        'torch',
        'transformers',
        'matplotlib',
        'pandas',
        'cv2',
        'mediapipe',
        'PySide6.QtWebEngine',
        'PySide6.QtWebEngineCore',
        'PySide6.QtWebEngineWidgets',
        'PySide6.QtPdf',
        'PySide6.QtPdfWidgets',
        'PySide6.QtQuick',
        'PySide6.QtQml',
        'PySide6.Qt3DCore',
        'PySide6.Qt3DRender',
        'PySide6.QtMultimedia',
        'PySide6.QtBluetooth',
        'PySide6.QtCharts',
        'PySide6.QtDataVisualization',
        'tkinter',
    ],
    noarchive=False,
    optimize=0,
)
pyz = PYZ(a.pure)

exe = EXE(
    pyz,
    a.scripts,
    [],
    exclude_binaries=True,
    name='Nue',
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=True,
    console=False,
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
)
coll = COLLECT(
    exe,
    a.binaries,
    a.datas,
    strip=False,
    upx=True,
    upx_exclude=[],
    name='Nue',
)
