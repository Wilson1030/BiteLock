# BiteLock 中文发布草稿

两个版本，复制就能发。下面的命令、数字、链接都对齐仓库的 `README.md` 和 `launch/show-hn.md`，发之前不用再改。

## 版本一：V2EX（分享创造）/ Linux.do

发帖提示：把 `assets/demo.gif` 贴在第一段后面，V2EX 和 Linux.do 都支持直接显示 GIF；有人在楼里问实现细节时，再补一张 `assets/architecture.png`。

### 标题

写了个 Git hook，专门拦 AI 改测试、加 skip 还报「全部通过」

### 正文

上周让 agent 修一个一直挂的测试。它给函数挂上 `@pytest.mark.skip`，删掉两行断言，然后回我「测试全部通过」。靠提示词劝它别偷懒没什么用，我干脆写了个东西，直接卡在 `git commit` 前面，名字叫 BiteLock。

`bitelock check --staged` 会跑你配好的测试和 lint，跑完把当前 `HEAD` 和暂存 diff 的 SHA-256 写成一张收据。pre-commit hook 在提交前再比一次：你中途又改了一行，或者 `HEAD` 变了，收据就失效，提交被打回。它顺带看暂存 diff 里有没有新增的 skip / xfail / `#[ignore]`、有没有净减少的断言、有没有动受保护的配置文件、新增行里像不像密钥。

没有接 LLM 判官，也不联网。判官自己也会被说服，确定性规则更省心。`Cargo.lock` 里没有任何网络依赖，CI 会查 `reqwest`、`hyper`、`tokio`、`ureq`、`rustls`、`openssl`，出现就挂。

Windows x86-64 strip 之后 4.14 MiB。Linux CI 上 `gate --staged` 中位数在 20 ms 以内；macOS 和 Windows CI 卡的是冷启动 20 ms 以内、比裸 Git 多出来的开销 30 ms 以内。

仓库里有 12 个合成的作弊用例：加 skip、删断言、`git rm` 整个测试文件、`git mv` 挪走再删断言、改受保护配置、改 policy、硬编码假密钥、收据生成后改一个字符。12/12 拦下，对应的 12 个正规修法 0 误报。

两个还不太行的地儿：只支持 Git，hg 和 jj 都没做；Windows 上慢的不是 `bitelock` 本身（`--version` 冷启动 4 到 5 ms），是 Git for Windows 那个 MSYS2 `git.exe`，光 `git diff --cached` 就要 21 到 28 ms，所以钩子的总耗时没 Linux 好看。

版本还停在 v0.2.0，边界情况肯定不少。它误伤了你正常的 diff，或者遇到奇怪的仓库结构，开 issue 说一声就行。

```sh
npx bitelock init
```

也可以走 `install.sh`（macOS / Linux）或 `install.ps1`（Windows），两个脚本都会先拿 `SHA256SUMS.txt` 校验 v0.2.0 的 release 包，再解压安装。

https://github.com/Wilson1030/BiteLock

## 版本二：即刻 / X 中文 / 朋友圈短帖

发帖提示：配 `assets/demo.mp4` 发视频，或者退一步贴 `assets/demo.gif`；短帖里不用再放架构图，链接预览会自己带出来。

### 正文

上周让 agent 修一个挂掉的测试，它给函数挂上 `@pytest.mark.skip`，顺手删掉两行断言，然后回我「全部通过」。

我写了个小工具 BiteLock，卡在 `git commit` 前面：`bitelock check --staged` 跑你配好的测试和 lint，把 `HEAD` 和暂存 diff 的 SHA-256 写成一张收据；你再改一行，收据就失效，提交被打回。暂存里冒出新增 skip、净减少的断言、动过的受保护配置，也直接拦。仓库里 12 个合成的作弊用例全拦下了，对应的正规修法没有误伤。不联网，不接 LLM 判官，Windows 二进制 strip 完 4.14 MiB，Linux 上 `gate --staged` 中位数不到 20 ms。

```sh
npx bitelock init
```

https://github.com/Wilson1030/BiteLock
