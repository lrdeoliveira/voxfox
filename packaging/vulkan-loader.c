/* Finds the graphics driver (Vulkan) when the app opens instead of requiring
 * it: a computer without one still starts, and the speech engine then runs on
 * the processor. These are the only driver functions the engine calls by name. */
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan_core.h>
#include <windows.h>
#include <string.h>

static HMODULE driver(void) {
    static HMODULE module;
    if (!module) module = LoadLibraryExW(L"vulkan-1.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    return module;
}

static FARPROC exported(const char *name) {
    HMODULE module = driver();
    return module ? GetProcAddress(module, name) : NULL;
}

/* Version 1.0 makes the engine report "no usable graphics card" and go on. */
static VKAPI_ATTR VkResult VKAPI_CALL old_version(uint32_t *version) {
    *version = VK_API_VERSION_1_0;
    return VK_SUCCESS;
}

VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL vkGetInstanceProcAddr(VkInstance instance, const char *name) {
    PFN_vkGetInstanceProcAddr real = (PFN_vkGetInstanceProcAddr)(void *)exported("vkGetInstanceProcAddr");
    PFN_vkVoidFunction found = real ? real(instance, name) : NULL;
    if (!found && strcmp(name, "vkEnumerateInstanceVersion") == 0) return (PFN_vkVoidFunction)old_version;
    return found;
}

VKAPI_ATTR void VKAPI_CALL vkGetPhysicalDeviceFeatures2(VkPhysicalDevice device, VkPhysicalDeviceFeatures2 *features) {
    PFN_vkGetPhysicalDeviceFeatures2 real = (PFN_vkGetPhysicalDeviceFeatures2)(void *)exported("vkGetPhysicalDeviceFeatures2");
    if (real) real(device, features);
}

VKAPI_ATTR void VKAPI_CALL vkCmdCopyBuffer(VkCommandBuffer commands, VkBuffer from, VkBuffer to, uint32_t count, const VkBufferCopy *regions) {
    static PFN_vkCmdCopyBuffer real;
    if (!real) real = (PFN_vkCmdCopyBuffer)(void *)exported("vkCmdCopyBuffer");
    if (real) real(commands, from, to, count, regions);
}
