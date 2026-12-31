//! curl and wget options: each is honored or refused, however it is written.

#![cfg(feature = "http_client")]

use async_trait::async_trait;
use bashkit::{
    Bash, HttpResponse, HttpTransport, HttpTransportError, HttpTransportRequest, NetworkAllowlist,
};
use std::sync::{Arc, Mutex};

const HOST: &str = "http://93.184.216.34";

type Requests = Arc<Mutex<Vec<HttpTransportRequest>>>;

/// A small site: `/r` and `/loop` redirect, `/away` leaves the origin, `/busy`
/// answers 503 until the third request, and the rest is by name.
struct Site(Requests);

#[async_trait]
impl HttpTransport for Site {
    async fn execute(
        &self,
        request: HttpTransportRequest,
    ) -> Result<HttpResponse, HttpTransportError> {
        let url = url::Url::parse(&request.url).unwrap();
        let range = request.headers.iter().find(|(name, _)| name == "Range");
        let range = range.map(|(_, value)| value.clone());
        let count = {
            let mut requests = self.0.lock().unwrap();
            requests.push(request);
            requests.len()
        };
        let answer = |status: u16, headers: &[(&str, &str)], body: &str| {
            let headers = headers.iter().map(|(n, v)| (n.to_string(), v.to_string()));
            Ok(HttpResponse {
                status,
                headers: headers.collect(),
                body: body.as_bytes().to_vec(),
            })
        };
        match url.path() {
            "/r" => answer(302, &[("Location", "/ok")], "moved\n"),
            "/loop" => answer(302, &[("Location", "/loop")], ""),
            "/away" => answer(302, &[("Location", "http://93.184.216.35/ok")], ""),
            "/busy" if count < 3 => answer(503, &[], "busy\n"),
            "/404" => answer(404, &[], "nope\n"),
            "/evil" => answer(
                200,
                &[("Content-Disposition", "attachment; filename=\"../../evil\"")],
                "ok\n",
            ),
            "/range" => match range.as_deref() {
                Some("bytes=5-") => answer(206, &[], "56789"),
                Some(_) => answer(416, &[], ""),
                None => answer(200, &[], "0123456789"),
            },
            "/big" => answer(200, &[], &"x".repeat(6_000_000)),
            _ => answer(200, &[("Content-Type", "text/plain")], "ok\n"),
        }
    }
}

struct Run {
    status: i32,
    stdout: String,
    stderr: String,
    requests: Vec<HttpTransportRequest>,
}

async fn run(script: &str) -> Run {
    let requests = Requests::default();
    let mut bash = Bash::builder()
        .network(NetworkAllowlist::allow_all())
        .http_transport(Arc::new(Site(requests.clone())))
        .build();
    let script = format!("mkdir /w; cd /w; U={HOST}; {script}");
    let result = bash.exec(&script).await.unwrap();
    let requests = std::mem::take(&mut *requests.lock().unwrap());
    Run {
        status: result.exit_code,
        stdout: result.stdout.to_string(),
        stderr: result.stderr.to_string(),
        requests,
    }
}

/// The report: `curl -fsSL URL` sent one request, printed nothing, and gave 0.
#[tokio::test]
async fn bundled_flags_follow_redirects() {
    for script in [
        "curl -fsSL $U/r",
        "curl -sL $U/r",
        "curl -sLo- $U/r",
        "curl -LfsS --url $U/r",
        "curl --location --sil $U/r",
        "wget -qO- $U/r",
        "wget -q --output-document=- $U/r",
    ] {
        let run = run(script).await;
        assert_eq!((run.status, &*run.stdout), (0, "ok\n"), "{script}");
        assert_eq!(run.requests.len(), 2, "{script}");
    }
}

#[tokio::test]
async fn every_spelling_of_a_value_is_read() {
    for script in [
        "curl -s -X PUT $U/p",
        "curl -sXPUT $U/p",
        "curl -sX PUT $U/p",
        "curl --request PUT $U/p -s",
        "curl --request=PUT -s $U/p",
        "wget -qO- --method=PUT $U/p",
        "wget -qO - --method put $U/p",
    ] {
        let run = run(script).await;
        assert_eq!(run.requests.len(), 1, "{script}");
        assert_eq!(run.requests[0].method.as_str(), "PUT", "{script}");
        assert!(run.requests[0].url.ends_with("/p"), "{script}");
    }
}

#[tokio::test]
async fn what_cannot_be_honored_is_an_error_and_sends_nothing() {
    for (script, message) in [
        ("curl -s --nope $U/ok", "option --nope: is unknown"),
        ("curl -s% $U/ok", "option -s%: is unknown"),
        ("curl -s --re x $U/ok", "is ambiguous"),
        ("curl -s $U/ok -o", "requires parameter"),
        ("curl -s -x proxy $U/ok", "doesn't support this"),
        ("curl -s -c jar $U/ok", "doesn't support this"),
        ("curl -s -b jar $U/ok", "doesn't support this"),
        ("curl -s --cacert f $U/ok", "doesn't support this"),
        ("curl -s -m soon $U/ok", "proper numerical"),
        ("curl -s -m -1 $U/ok", "positive numerical"),
        ("curl -s -I -d a $U/ok", "only select one HTTP request"),
        ("curl -s", "no URL specified"),
        ("wget -q --nope $U/ok", "unrecognized option '--nope'"),
        ("wget -% $U/ok", "invalid option -- '%'"),
        ("wget -r $U/ok", "wget:"),
        ("wget -T soon $U/ok", "Invalid time period"),
        ("wget $U/ok -O", "requires an argument"),
    ] {
        let run = run(script).await;
        assert_eq!(run.status, 2, "{script}: {}", run.stderr);
        assert!(run.stderr.contains(message), "{script}: {}", run.stderr);
        assert!(run.requests.is_empty(), "{script}");
        assert_eq!(run.stdout, "", "{script}");
    }
}

#[tokio::test]
async fn outputs_go_where_they_are_asked_to() {
    for (script, stdout) in [
        ("curl -s $U/ok $U/ok", "ok\nok\n"),
        ("curl -s -o a -o b $U/ok $U/404; cat a b", "ok\nnope\n"),
        ("curl -sO $U/d/name?q; cat name", "ok\n"),
        (
            "curl -s --create-dirs --output-dir d/e -o f $U/ok; cat d/e/f",
            "ok\n",
        ),
        (
            "echo a > f; curl -s --no-clobber -o f $U/ok; cat f f.1",
            "a\nok\n",
        ),
        ("curl -s -o - $U/ok; ls", "ok\n"),
        (
            "printf 01234 > f; curl -s -C - -o f $U/range; cat f",
            "0123456789",
        ),
        ("curl -si $U/404", "HTTP/1.1 404 Not Found\r\n\r\nnope\n"),
        (
            "curl -s -D h $U/404; cat h",
            "nope\nHTTP/1.1 404 Not Found\r\n\r\n",
        ),
        ("curl -sv $U/404 2>/dev/null", "nope\n"),
        ("curl -s -o /dev/null -w '%{http_code}' $U/404", "404"),
        ("curl -sf -o x -w '%{http_code}' $U/404; ls", "404"),
        ("curl -s --fail-with-body $U/404 || echo $?", "nope\n22\n"),
        ("wget -q $U/ok; wget -q $U/ok; ls", "ok\nok.1\n"),
        ("wget -q -P d $U/ok; cat d/ok", "ok\n"),
        ("wget -q $U/404 || echo $?; ls", "8\n"),
        ("wget -q -O f $U/ok $U/ok; cat f", "ok\nok\n"),
        (
            "printf 01234 > range; wget -qc $U/range; cat range",
            "0123456789",
        ),
        ("echo $U/ok > urls; wget -q -i urls -O -", "ok\n"),
    ] {
        let run = run(script).await;
        assert_eq!(run.stdout, stdout, "{script}: {}", run.stderr);
        assert_eq!(run.stderr, "", "{script}");
    }
}

#[tokio::test]
async fn redirects_stop_at_the_limit_and_leave_credentials_behind() {
    let looped = run("curl -sSL $U/loop").await;
    assert_eq!((looped.status, looped.requests.len()), (47, 11));
    let more = run("curl -sSL --max-redirs 1000 $U/loop").await;
    assert_eq!((more.status, more.requests.len()), (47, 11));
    let fewer = run("curl -sSL --max-redirs 2 $U/loop").await;
    assert_eq!((fewer.status, fewer.requests.len()), (47, 3));
    assert!(fewer.stderr.contains("Maximum (2) redirects followed"));
    let wget = run("wget -q --max-redirect=1000 $U/loop").await;
    assert_eq!((wget.status, wget.requests.len()), (8, 21));

    for script in [
        "curl -sL -u a:b -b c=d $U/away",
        "curl -sL --oauth2-bearer t -H 'Cookie: c=d' $U/away",
        "wget -qO- --user a --password b --header 'Cookie: c=d' $U/away",
    ] {
        let run = run(script).await;
        let sent = |at: usize| {
            let names = run.requests[at]
                .headers
                .iter()
                .map(|(n, _)| n.to_lowercase());
            names
                .filter(|n| n == "authorization" || n == "cookie")
                .count()
        };
        assert_eq!((sent(0), sent(1)), (2, 0), "{script}");
    }
}

/// The allowlist holds for every URL of a command and every redirect.
#[tokio::test]
async fn no_option_gets_around_the_allowlist() {
    for script in [
        "curl -s -L $U/away",
        "curl -s http://93.184.216.35/ok",
        "curl -s -o /dev/null $U/ok --url http://93.184.216.35/ok",
        "curl -s --retry 3 --retry-all-errors http://93.184.216.35/ok",
        "echo s > f; curl -s -T f http://93.184.216.35/",
        "wget -qO- $U/away",
        "echo http://93.184.216.35/ok > l; wget -q -i l",
    ] {
        let requests = Requests::default();
        let mut bash = Bash::builder()
            .network(NetworkAllowlist::new().allow(HOST))
            .http_transport(Arc::new(Site(requests.clone())))
            .build();
        let result = bash.exec(&format!("U={HOST}; {script}")).await.unwrap();
        assert_ne!(result.exit_code, 0, "{script}");
        assert!(result.stderr.contains("access denied"), "{script}");
        let requests = requests.lock().unwrap();
        assert!(requests.iter().all(|r| r.url.starts_with(HOST)), "{script}");
    }
}

/// A server cannot choose a path outside the directory of the download.
#[tokio::test]
async fn names_from_the_server_stay_in_the_directory() {
    let curl = run("curl -sOJ $U/evil; ls; ls /; ").await;
    assert!(curl.stdout.starts_with("evil\n"), "{}", curl.stdout);
    assert!(!curl.stdout["evil\n".len()..].contains("evil"));
    let again = run("echo mine > evil; curl -sSOJ $U/evil; echo $?; cat evil").await;
    assert_eq!(again.stdout, "23\nmine\n");
    let wget = run("wget -q --content-disposition $U/evil; ls").await;
    assert_eq!(wget.stdout, "evil\n");
}

/// Many URLs print together at most what one answer may bring.
#[tokio::test]
async fn output_of_many_urls_is_bounded() {
    let two = run("curl -s $U/big $U/big | wc -c; echo ${PIPESTATUS[0]}").await;
    assert_eq!(two.stdout, "6000000\n63\n", "{}", two.stderr);
    let wget = run("wget -qO- $U/big $U/big | wc -c").await;
    assert_eq!(wget.stdout, "6000000\n");
    // Files are bounded by the file system instead.
    let files = run("curl -s -o a -o b $U/big $U/big; echo $?").await;
    assert_eq!(files.stdout, "0\n", "{}", files.stderr);
}

#[tokio::test]
async fn retries_only_what_can_pass() {
    let run_busy = run("curl -s --retry 5 --retry-delay 0.01 -o f $U/busy; cat f").await;
    assert_eq!(run_busy.requests.len(), 3, "{}", run_busy.stderr);
    let missing = run("curl -s --retry 5 --retry-delay 0.01 $U/404").await;
    assert_eq!(missing.requests.len(), 1);
    let long = run("curl -s --retry 5 --retry-delay 5 --retry-max-time 1 $U/busy").await;
    assert_eq!(long.requests.len(), 1);
}

#[tokio::test]
async fn request_options_reach_the_server() {
    let run = run("echo 'X-File: 1' > h; echo data > f
         curl -s -H @h -H 'X-Empty;' -H 'User-Agent:' -r 0-1 -e http://ref --json '{}' $U/p
         curl -s -T f $U/dir/
         curl -s --post302 -L -d x $U/r
         curl -s -F 'a=@f;filename=\"q.txt\";type=text/x' --form-string 'b=@f;type=y' $U/p
         curl -s -G --url-query 'a=b c' -d d=1 $U/p?z")
    .await;
    let requests = &run.requests;
    let header = |at: usize, name: &str| {
        let mut headers = requests[at].headers.iter();
        headers
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(header(0, "x-file"), Some("1"));
    assert_eq!(header(0, "x-empty"), Some(""));
    assert_eq!(header(0, "range"), Some("bytes=0-1"));
    assert_eq!(header(0, "referer"), Some("http://ref"));
    assert_eq!(header(0, "content-type"), Some("application/json"));
    assert_eq!(header(0, "accept"), Some("application/json"));
    assert_ne!(header(0, "user-agent"), Some("curl/8.7.1"));
    assert_eq!(requests[1].method.as_str(), "PUT");
    assert!(requests[1].url.ends_with("/dir/f"));
    assert_eq!(requests[1].body.as_deref(), Some(&b"data\n"[..]));
    assert_eq!(requests[3].method.as_str(), "POST");
    assert_eq!(requests[3].body.as_deref(), Some(&b"x"[..]));
    let form = String::from_utf8(requests[4].body.clone().unwrap()).unwrap();
    assert!(form.contains("name=\"a\"; filename=\"q.txt\"\r\nContent-Type: text/x\r\n\r\ndata\n"));
    assert!(form.contains("name=\"b\"\r\n\r\n@f;type=y\r\n"));
    assert!(
        requests[5].url.ends_with("/p?z&a=b+c&d=1"),
        "{}",
        requests[5].url
    );
}
