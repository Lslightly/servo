# Lazy binding 内存测试

这组用例覆盖解析器创建 stub、JS 获取节点时的物化、移除子树后的回收，以及关闭窗口触发 runtime 销毁后的回收。

## 页面用例

- [00-MB.counts](00-MB.counts.html) 验证采样助手 `MB.counts()` 连续采样时，连同一次 `drain_pool_gc()` 前后，`JSObject` 计数没有净增长。
- [01-static-rainbow](01-static-rainbow.html.in) 由测试脚本在被 Git 忽略的 `.generated/` 中展开为静态 HTML，再验证大型静态 DOM 主要分配 `JSDomStub`。检查 stub 数量范围、stub 与 JSObject 的数量比例，以及当前 64 位构建下两类结构体的字节数。
- [02-create-element](02-create-element.html) 验证每次 `document.createElement()` 返回一个 JSObject，stub 数量和大小基本不变。移除子节点、释放 JS 引用、刷新布局并执行 GC 后，检查两类对象的数量和大小回到基线附近。
- [03-parser-insertadjacenthtml](03-parser-insertadjacenthtml.html) 验证 HTML 解析时按元素增加 stub，只查询第一个子节点会增加一个 JSObject 并减少 stub。清空子树、释放查询结果并在后续任务执行 GC，每轮检查数量和大小回到基线附近。
- [04-mixed](04-mixed.html) 在已有静态子树的页面中，同时保留 JS 创建的节点、解析器创建的 stub 和一个经查询物化的节点。检查两类对象的数量变化。保留静态子树，移除两批动态节点并执行 GC 后，再检查计数回到基线附近。
- [05-root-object-children-stubs](05-root-object-children-stubs.html) 解析整棵子树后只查询根节点，检查两类对象的数量和字节数变化，以及子节点整体保持 stub。移除整棵子树并执行 GC 后检查计数回到基线附近，并通过 `WeakRef` 验证根 JSObject 已被回收。
- [06-createElement-very-basic](06-createElement-very-basic.html) 按次检查 `createElement()` 返回后的计数，每创建一个节点净增一个 JSObject，JSDomStub 计数保持在基线。
- [07-shutdown-reclamation](07-shutdown-reclamation.html) 在同一容器内创建 256 个解析节点和 256 个 JS 创建的节点。CSV 检查两类计数均至少增加 256，并在清空容器、刷新布局、后续任务执行 GC 后回到基线附近。随后仍执行与其他页面相同的退出检查。

## 每页共用的退出检查

[check_stats.py](check_stats.py) 在 CSV 提供该列时，验证每页的所有采样都有相同的 `runtime_id`（进程 ID 加 runtime 创建序号），并按 `phase` 检查以下阶段。前七页各有一个 `page` 样本，07 页另外记录分配前和分配后的两个样本。

- `page → before_drain` 比较调用 `window.close()` 前以及进入 runtime 销毁后、清理 pool 前的计数。stub 允许下降 0～4，JSObject 允许下降 0～16，均为经验容差。
- `after_drain` 要求 Rust autorelease pool 的 `pool_count` 和 `pool_size` 归零。
- `after_shutdown_gc` 要求 `dom_stub_count` 和 `dom_stub_size` 相对 `after_drain` 的正数基线至少下降 90%。此阶段记录 JSObject 数量。
- `after_force_free` 在 `gc_free_all()` 返回后、runtime 释放前，要求 `dom_stub_count`、`dom_stub_size` 和 `obj_count` 归零。

## 与原目标对照

五种创建场景都有用例。原计划中的静态大页面由 01 覆盖，动态创建场景 02～05 都包含移除后的回收检查。全部页面都会关闭窗口并检查 runtime 销毁。当前还有以下缺口。

1. **创建阶段的 heap 和 pool 变化仍需补断言。** 01 检查的是对象结构体大小。CSV 有 `memory_used_size`、`malloc_size` 和 pool 字段，目前只对退出 drain 后的 pool 做归零断言。可以为 01 补整体堆大小的范围，为 02～05 补关键阶段的 pool 数量和字节数检查。04 也可补混合场景的对象大小变化。
2. **移除后的回收时点目前限定在显式 GC 后。** 02～05 已验证移除节点并释放引用后，执行 `drain_pool_gc()` 能回到基线附近。若“及时”还要求自然 GC 下的回收，需要额外测量移除后、显式 GC 前的计数，另设自然 GC 场景。
3. **部分用例在关闭前已移除动态节点。** 02～05 和 07 的退出检查覆盖剩余 runtime 对象。若要验证窗口关闭本身能清理大批仍挂在 DOM 上的动态节点，可补一个保留它们直到 `window.close()` 的用例。若还要求这批 JSObject 在强制清理前回收，需要追踪该批对象，或者为 `after_shutdown_gc` 的 JSObject 数量补经基线验证的范围。
4. **关闭前的容差容易受无关对象影响。** `page → before_drain` 的 4 和 16 用于约束采样间的变化。若实测表明正常关闭会超出范围，应先核对采样点和关闭行为，再决定是否调整经验阈值。

## 运行与查看 CSV

在仓库根目录运行。默认使用 `target/release/servoshell`，也可用 `--binary PATH` 指定本地 QuickJS 构建。

```sh
bash tests/gc/lazy-binding/memory/run.sh -x --verbose
bash tests/gc/lazy-binding/memory/run.sh -x --filter 07
```

[run.sh](run.sh) 会打印结果目录。传入 `-x` 后保留每页的 CSV 和日志，默认退出时清理目录。
