/*
 * The part of `unitctl web` that speaks libunit: an application of the type
 * "external".  It hands each request to unitctl_answer(), written in Rust,
 * and sends what that returns.  One request at a time.
 */

#include <string.h>
#include <strings.h>

#include <nxt_unit.h>
#include <nxt_unit_request.h>

typedef struct {
    const char  *start;
    size_t      length;
} unitctl_str_t;

typedef struct {
    uint16_t       status;
    unitctl_str_t  headers;  /* "Name: value\r\n", repeated. */
    unitctl_str_t  body;
} unitctl_answer_t;

void unitctl_answer(void *web, unitctl_str_t method, unitctl_str_t path,
    unitctl_str_t host, unitctl_str_t site, unitctl_answer_t *answer);


static unitctl_str_t
unitctl_header(nxt_unit_request_t *r, const char *name)
{
    size_t            length;
    uint32_t          i;
    unitctl_str_t     value = { "", 0 };
    nxt_unit_field_t  *f;

    length = strlen(name);

    for (i = 0; i < r->fields_count; i++) {
        f = &r->fields[i];

        if (f->name_length == length
            && strncasecmp(nxt_unit_sptr_get(&f->name), name, length) == 0)
        {
            value.start = nxt_unit_sptr_get(&f->value);
            value.length = f->value_length;
            break;
        }
    }

    return value;
}


static int
unitctl_send(nxt_unit_request_info_t *req, const unitctl_answer_t *a)
{
    int         rc;
    uint32_t    count;
    const char  *p, *end, *colon, *eol;

    count = 0;
    end = a->headers.start + a->headers.length;

    for (p = a->headers.start; p < end; p++) {
        count += (*p == '\n');
    }

    rc = nxt_unit_response_init(req, a->status, count, a->headers.length);
    if (rc != NXT_UNIT_OK) {
        return rc;
    }

    for (p = a->headers.start; p < end; p = eol + 2) {
        colon = memchr(p, ':', end - p);
        eol = memchr(p, '\r', end - p);

        if (colon == NULL || eol == NULL || colon > eol) {
            return NXT_UNIT_ERROR;
        }

        rc = nxt_unit_response_add_field(req, p, colon - p,
                                         colon + 2, eol - colon - 2);
        if (rc != NXT_UNIT_OK) {
            return rc;
        }
    }

    rc = nxt_unit_response_send(req);

    if (rc == NXT_UNIT_OK && a->body.length != 0) {
        rc = nxt_unit_response_write(req, a->body.start, a->body.length);
    }

    return rc;
}


static void
unitctl_request_handler(nxt_unit_request_info_t *req)
{
    unitctl_str_t       method, path;
    unitctl_answer_t    answer;
    nxt_unit_request_t  *r;

    r = req->request;

    method.start = nxt_unit_sptr_get(&r->method);
    method.length = r->method_length;
    path.start = nxt_unit_sptr_get(&r->path);
    path.length = r->path_length;

    unitctl_answer(req->unit->data, method, path, unitctl_header(r, "host"),
                   unitctl_header(r, "sec-fetch-site"), &answer);

    nxt_unit_request_done(req, unitctl_send(req, &answer));
}


/* Serves until unitd says to quit.  Returns 0 then. */
int
unitctl_libunit_run(void *web)
{
    int              rc;
    nxt_unit_ctx_t   *ctx;
    nxt_unit_init_t  init;

    memset(&init, 0, sizeof(init));
    init.data = web;
    init.callbacks.request_handler = unitctl_request_handler;

    ctx = nxt_unit_init(&init);
    if (ctx == NULL) {
        return -1;
    }

    rc = nxt_unit_run(ctx);
    nxt_unit_done(ctx);

    return rc;
}
