"""校验 Windows x64 分发包中的图标组及其引用的每一张图片。"""

from pathlib import Path
from struct import unpack_from
import sys


def resource_directory(exe):
    pe, = unpack_from("<I", exe, 0x3C)
    signature, machine, count = unpack_from("<4sHH", exe, pe)
    if signature != b"PE\0\0" or machine != 0x8664:
        raise ValueError("需要 Windows x64 可执行文件")
    # PE32+ 可选头中的第三个数据目录指向资源树。
    optional = pe + 24
    rva, size = unpack_from("<II", exe, optional + 112 + 2 * 8)
    header_size, = unpack_from("<H", exe, pe + 20)
    for index in range(count):
        section = optional + header_size + 40 * index
        address, length, offset = unpack_from("<III", exe, section + 12)
        if size and address <= rva and rva + size <= address + length:
            start = offset + rva - address
            return exe[start:start + size], rva
    raise ValueError("EXE 缺少资源目录")


def read_icon_resources(data, rva):
    def entries(offset):
        named, ids = unpack_from("<HH", data, offset + 12)
        for index in range(named, named + ids):
            yield unpack_from("<II", data, offset + 16 + index * 8)

    # 资源树按类型、编号和语言分层，目录偏移的最高位标识子目录。
    resources = {}
    for kind, directory in entries(0):
        if kind not in (3, 14):  # RT_ICON、RT_GROUP_ICON
            continue
        for number, languages in entries(directory & 0x7FFFFFFF):
            for _, leaf in entries(languages & 0x7FFFFFFF):
                address, length = unpack_from("<II", data, leaf)
                start = address - rva
                resources[kind, number] = data[start:start + length]
    return resources


def verify_icon(exe, ico):
    resources = read_icon_resources(*resource_directory(exe))
    group = resources.get((14, 1), b"")
    reserved, kind, count = unpack_from("<HHH", ico)
    if reserved or kind != 1 or not count or group[:6] != ico[:6]:
        raise ValueError("EXE 的图标组 1 缺失或与 AppIcon.ico 不匹配")
    for index in range(count):
        # ICO 目录项以文件偏移结尾，编译后的图标组用资源编号替换它。
        source = 6 + index * 16
        target = 6 + index * 14
        length, offset = unpack_from("<II", ico, source + 8)
        number, = unpack_from("<H", group, target + 12)
        if (group[target:target + 12] != ico[source:source + 12]
                or resources.get((3, number)) != ico[offset:offset + length]):
            raise ValueError(f"EXE 的图标资源 {number} 与 AppIcon.ico 不匹配")
    print(f"已验证 EXE 图标组及全部 {count} 个尺寸")


if __name__ == "__main__":
    icon = Path(__file__).resolve().parents[1] / "assets" / "AppIcon.ico"
    verify_icon(Path(sys.argv[1]).read_bytes(), icon.read_bytes())
