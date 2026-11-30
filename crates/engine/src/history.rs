use git2::{Commit, Oid, Signature, Sort};

use crate::{CoreError, Repository};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Author {
    pub name: String,
    pub email: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitInfo {
    pub id: String,
    pub message: String,
    pub author: Author,
    pub time: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogCursor {
    head: Oid,
    offset: usize,
}

impl LogCursor {
    pub fn new(head: &str, offset: usize) -> Result<Self, CoreError> {
        Ok(Self {
            head: Oid::from_str(head)?,
            offset,
        })
    }

    pub fn head(&self) -> String {
        self.head.to_string()
    }

    pub fn offset(&self) -> usize {
        self.offset
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogPage {
    pub commits: Vec<CommitInfo>,
    pub next: Option<LogCursor>,
}

impl Repository {
    pub fn commit(&self, message: &str, author: &Author) -> Result<String, CoreError> {
        let signature = Signature::now(&author.name, &author.email)?;
        let tree = self.repo.find_tree(self.index()?.write_tree()?)?;
        let parent = self.head_commit()?;
        let parents: Vec<&Commit<'_>> = parent.iter().collect();
        let id = self.repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )?;
        Ok(id.to_string())
    }

    pub fn log(&self, cursor: Option<&LogCursor>, limit: usize) -> Result<LogPage, CoreError> {
        let start = match cursor {
            Some(cursor) => *cursor,
            None => match self.head_commit()? {
                Some(head) => LogCursor {
                    head: head.id(),
                    offset: 0,
                },
                None => return Ok(LogPage::default()),
            },
        };
        let mut walk = self.repo.revwalk()?;
        walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
        walk.push(start.head)?;
        let mut ids = walk
            .skip(start.offset)
            .take(limit.saturating_add(1))
            .collect::<Result<Vec<_>, _>>()?;
        let next = (ids.len() > limit).then(|| LogCursor {
            head: start.head,
            offset: start.offset.saturating_add(limit),
        });
        ids.truncate(limit);
        let commits = ids
            .into_iter()
            .map(|id| Ok(commit_info(&self.repo.find_commit(id)?)))
            .collect::<Result<_, CoreError>>()?;
        Ok(LogPage { commits, next })
    }
}

fn commit_info(commit: &Commit<'_>) -> CommitInfo {
    let author = commit.author();
    CommitInfo {
        id: commit.id().to_string(),
        message: String::from_utf8_lossy(commit.message_bytes()).into_owned(),
        author: Author {
            name: String::from_utf8_lossy(author.name_bytes()).into_owned(),
            email: String::from_utf8_lossy(author.email_bytes()).into_owned(),
        },
        time: author.when().seconds(),
    }
}
