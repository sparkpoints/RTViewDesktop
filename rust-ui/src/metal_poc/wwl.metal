#include <metal_stdlib>
using namespace metal;

struct WindowLevel {
    float center;
    float width;
    uint columns;
    uint rows;
};

kernel void axial_wwl(texture2d<int, access::read> hu [[texture(0)]],
                      device uchar4 *output [[buffer(0)]],
                      constant WindowLevel &window [[buffer(1)]],
                      uint2 position [[thread_position_in_grid]]) {
    if (position.x >= window.columns || position.y >= window.rows) return;
    float value = float(hu.read(position).r);
    float lower = window.center - window.width / 2.0f;
    float upper = window.center + window.width / 2.0f;
    uchar gray = value <= lower ? uchar(0) : value >= upper ? uchar(255)
        : uchar(clamp((value - lower) / window.width * 255.0f, 0.0f, 255.0f));
    output[position.y * window.columns + position.x] = uchar4(gray, gray, gray, 255);
}
