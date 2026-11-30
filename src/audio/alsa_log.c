#include <alsa/asoundlib.h>

static void discard_alsa_log(const char *file, int line, const char *function,
                             int error, const char *format, ...)
{
    (void)file;
    (void)line;
    (void)function;
    (void)error;
    (void)format;
}

void termune_alsa_quiet(int enabled)
{
    snd_lib_error_set_handler(enabled ? discard_alsa_log : 0);
}
