/* Run one single-process compute benchmark, forwarding its output and exit
 * status. A small native parent keeps Python's RSS out of the Linux sample. */
#include <stdio.h>

#ifdef _WIN32
#include <windows.h>
#include <psapi.h>

int wmain(int argc, wchar_t **argv) {
    STARTUPINFOW startup = {0};
    PROCESS_INFORMATION process = {0};
    startup.cb = sizeof(startup);
    startup.dwFlags = STARTF_USESTDHANDLES;
    startup.hStdOutput = GetStdHandle(STD_OUTPUT_HANDLE);
    startup.hStdError = GetStdHandle(STD_ERROR_HANDLE);
    startup.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
    if (argc != 2 || !CreateProcessW(argv[1], NULL, NULL, NULL, TRUE, 0,
                                     NULL, NULL, &startup, &process)) return 1;
    CloseHandle(process.hThread);
    DWORD code;
    PROCESS_MEMORY_COUNTERS counters;
    if (WaitForSingleObject(process.hProcess, INFINITE) != WAIT_OBJECT_0 ||
        !GetExitCodeProcess(process.hProcess, &code) ||
        !GetProcessMemoryInfo(process.hProcess, &counters, sizeof(counters))) return 1;
    CloseHandle(process.hProcess);
    fprintf(stderr, "%llu\n", (unsigned long long)counters.PeakWorkingSetSize);
    return code == 0 && counters.PeakWorkingSetSize > 0 ? 0 : 1;
}
#else
#include <errno.h>
#include <spawn.h>
#include <sys/resource.h>
#include <sys/wait.h>
extern char **environ;

int main(int argc, char **argv) {
    pid_t pid, result;
    struct rusage usage;
    int status;
    if (argc != 2 || posix_spawn(&pid, argv[1], NULL, NULL, argv + 1, environ)) return 1;
    do {
        result = wait4(pid, &status, 0, &usage);
    } while (result < 0 && errno == EINTR);
    if (result != pid || !WIFEXITED(status) || usage.ru_maxrss <= 0) return 1;
    unsigned long long bytes = usage.ru_maxrss;
#ifdef __linux__
    bytes *= 1024;
#endif
    fprintf(stderr, "%llu\n", bytes);
    return WEXITSTATUS(status);
}
#endif
