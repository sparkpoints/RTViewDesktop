#!/usr/bin/env python3
"""生成 RTView-Hybrid 应用图标（放射三叶草主题）。

仅开发工具，需要 Pillow；Python 不是纯 Rust 桌面的运行依赖。
输出（不覆盖旧 Avalonia Assets）:
  assets/icon.png        512x512 (GPUI 产品图标 / macOS 打包源)
  assets/icon.ico        多尺寸 ICO (Windows 应用图标)
"""
import math
import os
import struct
from PIL import Image, ImageDraw

OUT_DIR = os.path.join(os.path.dirname(__file__), "..", "assets")
SIZE = 512  # 主渲染尺寸

BG_TOP = (38, 46, 60)      # 深蓝灰渐变顶部
BG_BOTTOM = (22, 26, 34)   # 底部
YELLOW = (255, 200, 40)
ORANGE = (255, 140, 30)
RING = (90, 170, 255)      # 描边蓝


def rounded_rect_mask(size, radius):
    m = Image.new("L", (size, size), 0)
    d = ImageDraw.Draw(m)
    d.rounded_rectangle([0, 0, size - 1, size - 1], radius=radius, fill=255)
    return m


def render(size):
    """按 SS 倍超采样绘制图标，返回 RGBA Image。"""
    ss = 4
    S = size * ss
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    px = img.load()

    cx = cy = S / 2
    radius_bg = S * 0.22          # 背景圆角半径
    r_outer = S * 0.46            # 背景圆（容器）半径
    r_blade_out = S * 0.40        # 叶片外半径
    r_blade_in = S * 0.175        # 叶片内半径
    r_center = S * 0.105          # 中心圆半径
    half_blade = math.radians(32) # 叶片半角宽

    for y in range(S):
        for x in range(S):
            # 背景圆角矩形（带渐变）
            fx, fy = x / S, y / S
            rx = max(abs(x - cx) - (S / 2 - radius_bg), 0)
            ry = max(abs(y - cy) - (S / 2 - radius_bg), 0)
            in_bg = math.hypot(rx, ry) <= radius_bg
            if not in_bg:
                continue
            t = fy
            r = int(BG_TOP[0] + (BG_BOTTOM[0] - BG_TOP[0]) * t)
            g = int(BG_TOP[1] + (BG_BOTTOM[1] - BG_TOP[1]) * t)
            b = int(BG_TOP[2] + (BG_BOTTOM[2] - BG_TOP[2]) * t)
            px[x, y] = (r, g, b, 255)

    d = ImageDraw.Draw(img)

    # 叶片（三个 64° 扇环）
    for k in range(3):
        a0 = math.radians(k * 120 - 90 - 32)
        a1 = math.radians(k * 120 - 90 + 32)
        d.pieslice(
            [cx - r_blade_out, cy - r_blade_out, cx + r_blade_out, cy + r_blade_out],
            start=math.degrees(a0), end=math.degrees(a1),
            fill=YELLOW + (255,),
        )
        # 挖掉内圈（用背景色扇环覆盖内半径以内部分）
        d.pieslice(
            [cx - r_blade_in, cy - r_blade_in, cx + r_blade_in, cy + r_blade_in],
            start=0, end=360, fill=None,
        )

    # 重新用遮罩法合成更干净的三叶草（覆盖上面的近似画法）
    blade = Image.new("L", (S, S), 0)
    bd = ImageDraw.Draw(blade)
    for k in range(3):
        a0 = k * 120 - 90 - 32
        a1 = k * 120 - 90 + 32
        bd.pieslice(
            [cx - r_blade_out, cy - r_blade_out, cx + r_blade_out, cy + r_blade_out],
            start=a0, end=a1, fill=255,
        )
    hole = Image.new("L", (S, S), 0)
    hd = ImageDraw.Draw(hole)
    hd.ellipse(
        [cx - r_blade_in, cy - r_blade_in, cx + r_blade_in, cy + r_blade_in],
        fill=255,
    )
    # 中心圆
    center_c = Image.new("L", (S, S), 0)
    cd = ImageDraw.Draw(center_c)
    cd.ellipse(
        [cx - r_center, cy - r_center, cx + r_center, cy + r_center],
        fill=255,
    )
    blade_alpha = Image.composite(Image.new("L", (S, S), 255), blade, hole)
    final_shape = Image.composite(blade_alpha, Image.new("L", (S, S), 0), Image.new("L", (S, S), 255))
    trefoil = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    trefoil.putalpha(final_shape)
    # 渐变黄色: 顶部亮黄 -> 底部橙
    grad = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    gp = grad.load()
    for y in range(S):
        t = y / S
        rr = int(YELLOW[0] + (ORANGE[0] - YELLOW[0]) * t)
        gg = int(YELLOW[1] + (ORANGE[1] - YELLOW[1]) * t)
        bb = int(YELLOW[2] + (ORANGE[2] - YELLOW[2]) * t)
        for x in range(S):
            a = trefoil.getpixel((x, y))[3]
            if a:
                gp[x, y] = (rr, gg, bb, a)
    img = Image.alpha_composite(img, grad)

    # 外描边圆环
    ring = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    rd = ImageDraw.Draw(ring)
    rw = max(2, int(S * 0.012))
    rd.ellipse(
        [cx - r_outer, cy - r_outer, cx + r_outer, cy + r_outer],
        outline=RING + (230,), width=rw,
    )
    img = Image.alpha_composite(img, ring)

    # 裁回主尺寸（区域平均降采样，自带抗锯齿）
    img = img.resize((size, size), Image.LANCZOS)
    return img


def write_png(img, path):
    img.save(path, "PNG")


def write_ico(img, path):
    """生成多尺寸 ICO（嵌入 PNG 帧）。"""
    sizes = [16, 24, 32, 48, 64, 128, 256]
    frames = []
    for s in sizes:
        f = img.resize((s, s), Image.LANCZOS)
        import io
        buf = io.BytesIO()
        f.save(buf, "PNG")
        frames.append((s, buf.getvalue()))

    with open(path, "wb") as fp:
        # ICONDIR
        fp.write(struct.pack("<HHH", 0, 1, len(frames)))
        offset = 6 + 16 * len(frames)
        for s, data in frames:
            b = 0 if s >= 256 else s
            fp.write(struct.pack("<BBBBHHII", b, b, 0, 0, 1, 32, len(data), offset))
            offset += len(data)
        for _, data in frames:
            fp.write(data)


def main():
    os.makedirs(OUT_DIR, exist_ok=True)
    img = render(SIZE)
    png_path = os.path.join(OUT_DIR, "icon.png")
    ico_path = os.path.join(OUT_DIR, "icon.ico")
    write_png(img, png_path)
    write_ico(img, ico_path)
    print("written:", os.path.abspath(png_path))
    print("written:", os.path.abspath(ico_path))


if __name__ == "__main__":
    main()
