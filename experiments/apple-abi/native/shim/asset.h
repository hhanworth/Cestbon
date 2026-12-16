#pragma once
#include "import.h"
#include <stdint.h>

// 账号所有者线程启动与收取资产，Apple 的操作队列完成 HTTP 请求。
int asset_start(const imports::SharedPointer* lease_session, uint64_t song, void** output, bool transfer = false);
// 0 为等待，1 为已取得 HLS 资产，2 为服务要求重新认证，负数为终止错误。
// 成功时返回自有 shared_ptr，其他分支将它保持为空。
int asset_poll(void* request, imports::SharedPointer* asset, int32_t* service_status);
// 原生取消作用于整份租约，仍有别的资产在途时只释放本请求的引用。
int asset_close(void* request, bool cancel_pending);
