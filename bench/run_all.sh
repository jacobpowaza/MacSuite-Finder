#!/bin/sh
# Runs every benchmark configuration round-robin (to spread desktop/GPU noise evenly);
# raw results accumulate in results/<config>.json
cd "$(dirname "$0")"
R=./run_bench.py
W=wgpu_raw/target/release/wgpu_raw; I=iced/target/release/iced_bench; G=gtk4/target/release/gtk4_bench
ROUNDS=${ROUNDS:-3}
for round in $(seq 1 $ROUNDS); do
  python3 $R wgpu_vk_fifo        $W 1 WGPU_BACKEND=vulkan BENCH_PRESENT=fifo
  python3 $R wgpu_vk_immediate   $W 1 WGPU_BACKEND=vulkan BENCH_PRESENT=immediate
  python3 $R wgpu_gl_fifo        $W 1 WGPU_BACKEND=gl BENCH_PRESENT=fifo
  python3 $R iced_vk_autovsync   $I 1 WGPU_BACKEND=vulkan
  python3 $R iced_vk_immediate   $I 1 WGPU_BACKEND=vulkan ICED_PRESENT_MODE=immediate
  python3 $R iced_gl_autovsync   $I 1 WGPU_BACKEND=gl
  python3 $R iced_vk_full_immediate $I 1 WGPU_BACKEND=vulkan ICED_PRESENT_MODE=immediate BENCH_MODE=full
  python3 $R gtk4_gl_blur        $G 1 GSK_RENDERER=gl
  python3 $R gtk4_vulkan_blur    $G 1 GSK_RENDERER=vulkan
  python3 $R gtk4_gl_noblur      $G 1 GSK_RENDERER=gl BENCH_BLUR=0
  python3 $R gtk4_vulkan_noblur  $G 1 GSK_RENDERER=vulkan BENCH_BLUR=0
  python3 $R gtk4_gl_cssbackdrop     $G 1 GSK_RENDERER=gl BENCH_BLUR=css
  python3 $R gtk4_vulkan_cssbackdrop $G 1 GSK_RENDERER=vulkan BENCH_BLUR=css
done
