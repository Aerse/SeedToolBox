//! Script snippets offered above the editors.

pub const PRE: &[(&str, &str)] = &[
    ("设置环境变量", "pm.environment.set(\"name\", \"value\");"),
    (
        "设置集合变量",
        "pm.collectionVariables.set(\"name\", \"value\");",
    ),
    ("设置全局变量", "pm.globals.set(\"name\", \"value\");"),
    ("设置局部变量", "pm.variables.set(\"name\", \"value\");"),
    ("读取变量", "const value = pm.variables.get(\"name\");"),
    (
        "加请求头",
        "pm.request.headers.upsert({ key: \"X-Request-Id\", value: pm.variables.replaceIn(\"{{$guid}}\") });",
    ),
    (
        "时间戳变量",
        "pm.variables.set(\"ts\", Date.now().toString());",
    ),
    ("输出日志", "console.log(pm.request.url.toString());"),
];

pub const TEST: &[(&str, &str)] = &[
    (
        "状态码是 200",
        "pm.test(\"状态码是 200\", function () {\n    pm.response.to.have.status(200);\n});",
    ),
    (
        "响应时间小于 500ms",
        "pm.test(\"响应时间小于 500ms\", function () {\n    pm.expect(pm.response.responseTime).to.be.below(500);\n});",
    ),
    (
        "响应体包含文字",
        "pm.test(\"响应体包含文字\", function () {\n    pm.expect(pm.response.text()).to.include(\"文字\");\n});",
    ),
    (
        "JSON 字段等于",
        "pm.test(\"JSON 字段检查\", function () {\n    const json = pm.response.json();\n    pm.expect(json.id).to.eql(1);\n});",
    ),
    (
        "有响应头",
        "pm.test(\"有 Content-Type 响应头\", function () {\n    pm.response.to.have.header(\"Content-Type\");\n});",
    ),
    (
        "存下 token",
        "const json = pm.response.json();\npm.environment.set(\"token\", json.token);",
    ),
    (
        "状态码是 2xx",
        "pm.test(\"请求成功\", function () {\n    pm.response.to.be.success;\n});",
    ),
];
