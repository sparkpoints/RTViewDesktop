#include <metal_stdlib>
using namespace metal;

kernel void dvh_histogram(device const uint *bin_indices [[buffer(0)]],
                          device atomic_uint *counts [[buffer(1)]],
                          constant uint &sample_count [[buffer(2)]],
                          constant uint &bin_count [[buffer(3)]],
                          uint position [[thread_position_in_grid]]) {
    if (position >= sample_count) return;
    uint bin = bin_indices[position];
    if (bin >= bin_count) return;
    atomic_fetch_add_explicit(&counts[bin], 1u, memory_order_relaxed);
}
