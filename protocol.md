# key-copy 传输协议 v1

传输介质是**键盘**：发送端逐字符"敲"出文本，接收端用低级键盘钩子读取字符流。
因此帧必须只由可打印字符组成，且任何非法数据都能被安全丢弃。

## 1. 字符集

帧内只出现：

```
0 1 2 3 4 5 6 7 8 9 a b c d e f      （小写十六进制）
/                                     （开始位 START = 0x2F）
;                                     （停止位 STOP  = 0x3B）
```

全部是 US 布局下**不需要 Shift** 的按键，注入最快、且不受键盘布局影响。

## 2. 帧结构

```
 /  body  xor32  crc32  ;
 │    │     │      │    └── 停止位 ';'
 │    │     │      └─────── CRC32(8 hex)，覆盖 body+xor32 的全部 ASCII 字节
 │    │     └────────────── XOR32(8 hex)，只覆盖载荷字节（数据块内容 / 文件名字节）
 │    └──────────────────── 固定宽度字段，见下
 └───────────────────────── 开始位 '/'
```

* **XOR32** = 把载荷字节按位置 0,1,2,3,0,1,… 异或进 4 个字节，再按小端拼成 u32。
* **CRC32** = IEEE 802.3（`crc32fast`），输入是 `body || xor32` 的 ASCII 字节。
* 十六进制一律小写；接收端解析时会先转小写，因此大写也能收。

## 3. 三种帧

字段都是定长十六进制，`u64` 用 16 位、`u32` 用 8 位、`u16` 用 4 位。

### 3.1 hello（`h`）——文件描述，总是第一个发

```
h sid(8) total_bytes(16) chunk_size(4) chunk_count(8) file_crc(8) name_len(4) name_hex(2*n) xor32(8)
```

| 字段 | 含义 |
| --- | --- |
| `sid` | 本次传输的会话号（发送端生成，随机非零） |
| `total_bytes` | 文件总字节数 |
| `chunk_size` | 每块字节数，默认 1024（即"1 次发送 1K"） |
| `chunk_count` | 总块数 = ceil(total_bytes / chunk_size) |
| `file_crc` | 整个文件的 CRC32 |
| `name_len` / `name_hex` | 文件名 UTF-8 字节长度 / 其十六进制编码（支持中文名） |

块数计算：`chunk_count = (total_bytes + chunk_size - 1) / chunk_size`。
最后一块长度 = `total_bytes - (chunk_count-1)*chunk_size`，可能短于 chunk_size。

### 3.2 data（`d`）——一块数据

```
d sid(8) index(8) chunk_count(8) data_len(4) data_hex(2*len) xor32(8)
```

| 字段 | 含义 |
| --- | --- |
| `index` | 块序号，从 0 开始，连续 |
| `chunk_count` | 冗余携带，防止跨会话串包 |
| `data_len` | 本块字节数（1..=4096） |
| `data_hex` | 块内容的十六进制 |

1 KB 块的整帧长度 = `1+1+8+8+8+4+2048+8+8+1 = 2095` 个字符。

### 3.3 end（`e`）——结束帧，最后一块之后发

```
e sid(8) chunk_count(8) file_crc(8) xor32(8)   （xor32 恒为 0）
```

接收端用它确认"块都齐了 + 文件 CRC 对得上"，然后改名 `.part` → 正式文件名。

## 4. 接收端的判定规则（核心）

接收端维护 `next_idx`（期望的下一块序号），并把它写进二维码。

| 收到 | 校验 | 动作 |
| --- | --- | --- |
| 任意帧 | CRC 或 XOR 错 | **整帧丢弃**，什么都不改，不刷新二维码 |
| hello，`sid` 与当前会话相同 | - | 幂等，重刷二维码 |
| hello，会话不同且当前空闲 / 已完成 / 超过 8 s 无数据 | - | 开新会话（新建 `.part`，`next_idx=0`） |
| hello，会话不同但正在接收 | - | 忽略，日志提示先在接收端点"重置" |
| data，`index == next_idx` 且长度正确 | OK | 写入、`next_idx+1`、**刷新二维码** |
| data，`index < next_idx` | OK | 计入"重复帧"，不改状态（等价于 ACK） |
| data，`index > next_idx` | OK | 丢弃（乱序），等发送端重发缺块 |
| data，长度与文件大小推算不符 | - | 丢弃 |
| 半截帧 1.5 s 没有新字符 | - | 清空缓冲 |
| 缓冲超过 8448 字符 | - | 丢弃并计数 |

**只有"合法且正好是期望的那一块"才会推进并刷新二维码**，这就是天然的停等 ACK：
发送端只要看二维码里的 `next` 是否大于当前块号，就知道这一块到底送没送到。

## 5. 二维码内容

| 状态 | 二维码文本 |
| --- | --- |
| 空闲 | `init` |
| 接收中 | `receving|<sid 8 hex>|<next_idx>|<chunk_count>|<ok\|err>` |
| 完成 | `done|<sid 8 hex>|<chunk_count>|<ok\|err>` |

（"receving" 按需求原文拼写；解析器同时接受 `receiving`。）

示例：`receving|1a2b3c4d|17|4096|ok` 表示会话 1a2b3c4d，已收 17 块，共 4096 块，下一块是 17。

## 6. 发送端状态机

```
选文件 → [发送]
   ↓ 倒计时(默认 3s，留给用户切换到远控窗口)
   ↓ 确认前台不是本程序（可选：标题包含过滤）
等待二维码 ∈ {init, done}        ← 120 s 超时；若一直是 receving 提示先点重置
   ↓
发 hello，等二维码出现 receving|本会话|...   ← 超时重发 hello
   ↓
for idx in 0..chunk_count:
    发 data(idx)
    等二维码 next > idx（或 done|本会话）      ← 超时 retry_ms 后重发本块，可无限重试
   ↓
发 end，等 done|本会话                        ← 超时重发
   ↓
完成
```

任意时刻点"停止"→ 立刻中断注入（`AtomicBool` 每字符检查），已确认的块保留。

## 7. 参考实现位置

| 内容 | 文件 |
| --- | --- |
| 帧编解码、流式解析器 | `keycopy-core/src/proto.rs` |
| 二维码载荷与渲染 | `keycopy-core/src/qrtext.rs` |
| GDI 截屏 + rqrr 解码 | `keycopy-core/src/screen.rs` |
| SendInput 注入 | `keycopy-core/src/inject.rs` |
| WH_KEYBOARD_LL 钩子 | `keycopy-core/src/hook.rs` |
| 接收端状态机 | `receiver/src/worker.rs` |
| 发送端状态机 | `sender/src/worker.rs` |
