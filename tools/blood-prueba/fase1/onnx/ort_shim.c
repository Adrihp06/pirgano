/* Puente mínimo: carga ONNX Runtime con dlopen (como `ort` con load-dynamic) y ejecuta un modelo 1x3 -> 1x2. */
#include <dlfcn.h>
#include <stddef.h>
#include "onnxruntime_c_api.h"
#define T(e) do { OrtStatus *s = (e); if (s) { o->ReleaseStatus(s); return -5; } } while (0)
int mini_run(const char *lib, const char *model, const float *x, size_t nx, float *y, size_t ny) {
    void *h = dlopen(lib, RTLD_NOW);
    if (!h) return -2;
    const OrtApiBase *(*base)(void) = (const OrtApiBase *(*)(void))dlsym(h, "OrtGetApiBase");
    if (!base) return -3;
    const OrtApi *o = base()->GetApi(20);
    if (!o) return -4;
    OrtEnv *env; OrtSessionOptions *so; OrtSession *se; OrtMemoryInfo *mi; OrtValue *in = NULL, *out = NULL; float *p;
    int64_t dim[2] = {1, (int64_t)nx};
    T(o->CreateEnv(ORT_LOGGING_LEVEL_WARNING, "b", &env));
    T(o->CreateSessionOptions(&so));
    T(o->CreateSession(env, model, so, &se));
    T(o->CreateCpuMemoryInfo(OrtArenaAllocator, OrtMemTypeDefault, &mi));
    T(o->CreateTensorWithDataAsOrtValue(mi, (void *)x, nx * 4, dim, 2, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &in));
    const char *ni[] = {"x"}, *no[] = {"y"};
    T(o->Run(se, NULL, ni, (const OrtValue *const *)&in, 1, no, 1, &out));
    T(o->GetTensorMutableData(out, (void **)&p));
    for (size_t i = 0; i < ny; i++) y[i] = p[i];
    return 0;
}
