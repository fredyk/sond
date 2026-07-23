# RESP Client: Redis Library for Sond

A full RESP2 (REdis Serialization Protocol) encoder, parser, and TCP client library.

## Structure

| File | Description |
| -- | -- |
| `resp.snd` | RESP encoder/decoder (purity: pure, unit-testable) |
| `resp_test.snd` | Tests for resp.snd (100% coverage) |
| `client.snd` | TCP client with typed command helpers |
| `client_test.snd` | One test per command against a one-shot local server |

## Commands covered

### String commands

`SET`, `GET`, `SETEX`, `GETSET`, `APPEND`, `STRLEN`, `INCR`, `INCRBY`, `DECR`, `DECRBY`

### Key commands

`DEL`, `EXISTS`, `EXPIRE`, `TTL`, `TYPE`, `KEYS`, `RENAME`, `FLUSHDB`, `DBSIZE`, `SELECT`

### List commands

`LPUSH`, `RPUSH`, `LPOP`, `RPOP`, `LLEN`, `LRANGE`, `LINDEX`, `LSET`, `LTRIM`, `LREM`

### Hash commands

`HSET`, `HGET`, `HDEL`, `HGETALL`, `HLEN`, `HKEYS`, `HVALS`, `HEXISTS`, `HINCRBY`

### Set commands

`SADD`, `SREM`, `SMEMBERS`, `SISMEMBER`, `SCARD`, `SPOP`, `SRANDMEMBER`, `SDIFF`, `SINTER`, `SUNION`

### Sorted set commands

`ZADD`, `ZRANGE`, `ZSCORE`, `ZCARD`, `ZREM`, `ZRANK`, `ZREVRANK`, `ZINCRBY`, `ZCOUNT`,
`ZLEXCOUNT`, `ZREMRANGEBYRANK`, `ZREMRANGEBYSCORE`, `ZREMRANGEBYLEX`,
`ZRANGEBYSCORE`, `ZRANGEBYLEX`, `ZINTERSTORE`, `ZUNIONSTORE`, `ZMSCORE`

### Server commands

`PING`, `ECHO`, `INFO`, `CONFIG GET`, `SAVE`, `BGSAVE`, `LASTSAVE`, `SHUTDOWN`,
`DEBUG OBJECT`, `MONITOR`, `CLIENT LIST`, `CLIENT KILL`, `AUTH`, `QUIT`,
`TIME`, `UPTIME`, `SLAVEOF`, `WAIT`

### Transactions (MULTI/EXEC)

`MULTI`, `EXEC`, `DISCARD`, `WATCH`, `UNWATCH`

### Pub/Sub

`SUBSCRIBE`, `UNSUBSCRIBE`, `PSUBSCRIBE`, `PUNSUBSCRIBE`, `PUBLISH`

## API

```sond
include "any/db/redis/client.snd"

let fd = redis_connect("127.0.0.1", 6379)     // a socket, or -1
let r = redis_set(fd, "key", "value")         // a *Reply
let g = redis_get(fd, "key")
// g.kind == 36 ($), g.text is the content; g.num == -1 for nil
redis_close(fd)
```

A `*Reply` (`resp.snd`) has `kind` (`+` 43, `-` 45, `:` 58, `$` 36, `*` 42; 0 when the connection
ended before a whole value arrived, -1 when the input is not RESP), `num`, `text` and `items`.
A command over several keys takes a `*Vec<*Bytes>`. `redis_call` sends any command built with
`rc_new`, `rc_s`, `rc_i` and `rc_l`.
